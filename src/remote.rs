//! ほかのプログラムからの検索の受け付け。

use crate::engine::{Engine, Found};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE,
};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAGS_AND_ATTRIBUTES, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::*;
use windows::core::HSTRING;

/// 1 回の検索で受け取れる最大の件数。
pub const LARGEST_LIMIT: u32 = 10_000;

/// 検索文の最大の長さ（UTF-8 のバイト数）。
pub const LONGEST_TEXT: u32 = 4096;

const BUFFER: u32 = 1 << 16;
const LONGEST_CATCH_UP: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(5);

/// 受け付けに使う名前付きパイプの名前。
pub fn pipe_name(name: &str) -> String {
    format!(r"\\.\pipe\{name}-search")
}

/// 検索の受け付けの開始。
///
/// 同じ名前で受け付けているプログラムが既にある場合はエラーを返す。
pub fn serve(name: &str, engine: Arc<Engine>) -> io::Result<()> {
    let name = pipe_name(name);
    let mut waiting = create(&name, FILE_FLAG_FIRST_PIPE_INSTANCE)?;
    thread::spawn(move || {
        loop {
            let connected = connect(&waiting);
            let Ok(next) = create(&name, FILE_FLAGS_AND_ATTRIBUTES(0)) else {
                return;
            };
            let client = std::mem::replace(&mut waiting, next);
            if connected {
                let engine = engine.clone();
                thread::spawn(move || {
                    let _ = answer(client, &engine);
                });
            }
        }
    });
    Ok(())
}

/// 接続待ちの名前付きパイプの作成。
fn create(name: &str, first: FILE_FLAGS_AND_ATTRIBUTES) -> io::Result<File> {
    // SAFETY: 名前は呼び出しの間有効で、ほかにポインタを渡さない。
    let handle = unsafe {
        CreateNamedPipeW(
            &HSTRING::from(name),
            PIPE_ACCESS_DUPLEX | first,
            PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            BUFFER,
            BUFFER,
            0,
            None,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: 作ったばかりのハンドルで、ほかに所有者がいない。
    Ok(unsafe { File::from_raw_handle(handle.0) })
}

/// 接続の待機。接続したとき `true` を返す。
fn connect(pipe: &File) -> bool {
    // SAFETY: ハンドルは `pipe` が所有しており、呼び出しの間有効である。
    unsafe { ConnectNamedPipe(HANDLE(pipe.as_raw_handle()), None) }.is_ok()
        || io::Error::last_os_error().raw_os_error() == Some(ERROR_PIPE_CONNECTED.0 as i32)
}

/// 1 つの接続への応答。
fn answer(mut client: File, engine: &Engine) -> io::Result<()> {
    let limit = read_number(&mut client)?.min(LARGEST_LIMIT);
    let length = read_number(&mut client)?;
    if length > LONGEST_TEXT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut text = vec![0; length as usize];
    client.read_exact(&mut text)?;
    engine.catch_up_within(LONGEST_CATCH_UP);
    let mut reply = String::new();
    for found in engine.search_files(&String::from_utf8_lossy(&text), limit as usize) {
        if let Found::File { path, folder } = found {
            reply += &path;
            reply += if folder { "\\\n" } else { "\n" };
        }
    }
    client.write_all(&(reply.len() as u32).to_le_bytes())?;
    client.write_all(reply.as_bytes())?;
    client.sync_all()
}

/// 整数の読み取り。
fn read_number(from: &mut File) -> io::Result<u32> {
    let mut bytes = [0; 4];
    from.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

/// 動いている alcedo での検索。
///
/// フルパスを良く合う順に返し、フォルダーの末尾には `\` を付ける。アプリは含めない。
/// alcedo が動いていない場合は `NotFound` のエラーを、`text` が `LONGEST_TEXT` を超える場合もエラーを返す。
pub fn search(name: &str, text: &str, limit: u32) -> io::Result<Vec<String>> {
    let mut pipe = open(&pipe_name(name))?;
    let mut request = Vec::new();
    request.extend(limit.to_le_bytes());
    request.extend((text.len() as u32).to_le_bytes());
    request.extend(text.as_bytes());
    pipe.write_all(&request)?;
    let mut reply = vec![0; read_number(&mut pipe)? as usize];
    pipe.read_exact(&mut reply)?;
    let reply = String::from_utf8(reply).map_err(io::Error::other)?;
    Ok(reply.lines().map(str::to_owned).collect())
}

/// 受け付けへの接続。ほかの接続で塞がっているときは、最長 `LONGEST_WAIT` まで空きを待つ。
fn open(name: &str) -> io::Result<File> {
    let start = Instant::now();
    loop {
        let result = OpenOptions::new().read(true).write(true).open(name);
        match result {
            Err(e)
                if e.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32)
                    && start.elapsed() < LONGEST_WAIT =>
            {
                // SAFETY: 名前は呼び出しの間有効である。
                let _ = unsafe { WaitNamedPipeW(&HSTRING::from(name), 100) };
            }
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::App;
    use crate::updater;

    #[test]
    fn cli_1_cli_2_answers_other_programs() {
        let name = format!("alcedo-remote-{}", std::process::id());
        let work = std::env::temp_dir().join(&name);
        let engine = Arc::new(updater::tests::sample(
            &work,
            &["資料/見積.txt", "資料/図.png"],
        ));
        let apps = ["資料アプリ", "資料ツール"].map(|name| App {
            name: name.into(),
            id: name.into(),
        });
        engine.set_apps(apps.into());
        let missing = search(&name, "資料", 10).map_err(|e| e.kind());
        serve(&name, engine.clone()).unwrap();
        let again = serve(&name, engine).is_err();
        let all = search(&name, "資料", 10).unwrap();
        let few = search(&name, "シリョウ 資料", 10).unwrap();
        let one = search(&name, "資料", 1).unwrap();
        let longest = format!("見積{}", " ".repeat(LONGEST_TEXT as usize - 6));
        let at_limit = search(&name, &longest, 10).unwrap();
        let over_limit = search(&name, &format!("{longest} "), 10);
        let clients: Vec<_> = (0..8)
            .map(|_| {
                let name = name.clone();
                std::thread::spawn(move || search(&name, "見積", 10).unwrap().len())
            })
            .collect();
        let counts: Vec<usize> = clients.into_iter().map(|c| c.join().unwrap()).collect();
        std::fs::remove_dir_all(&work).unwrap();
        assert_eq!(missing, Err(io::ErrorKind::NotFound));
        assert!(again);
        assert_eq!(all[0], "X:\\資料\\");
        assert_eq!(all.len(), 3, "{all:?}");
        assert!(all.contains(&"X:\\資料\\見積.txt".to_owned()));
        assert!(few.is_empty());
        assert_eq!(one, ["X:\\資料\\"]);
        assert_eq!(at_limit, ["X:\\資料\\見積.txt"]);
        assert!(over_limit.is_err(), "CLI-6: {over_limit:?}");
        assert_eq!(counts, [1; 8]);
    }
}
