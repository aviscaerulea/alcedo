//! 索引役が接続する名前付きパイプ。

use std::fs::File;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::thread::sleep;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
use windows::Win32::System::Pipes::*;
use windows::core::HSTRING;

const BUFFER: u32 = 1 << 20;
const POLL: Duration = Duration::from_millis(20);

/// 接続待ちの名前付きパイプの作成。
///
/// 同じ名前のパイプが既にある場合はエラーを返す。
pub fn create(name: &str) -> io::Result<File> {
    // SAFETY: 名前は呼び出しの間有効で、ほかにポインタを渡さない。
    let handle = unsafe {
        CreateNamedPipeW(
            &HSTRING::from(name),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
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

/// 索引役の接続の待機。
///
/// `limit` を過ぎても接続がない場合はエラーを返す。
pub fn accept(pipe: &File, limit: Duration) -> io::Result<()> {
    let handle = HANDLE(pipe.as_raw_handle());
    let start = Instant::now();
    loop {
        // SAFETY: ハンドルは `pipe` が所有しており、呼び出しの間有効である。
        let connected = unsafe { ConnectNamedPipe(handle, None) }.is_ok()
            || io::Error::last_os_error().raw_os_error() == Some(ERROR_PIPE_CONNECTED.0 as i32);
        // SAFETY: 同上。`PIPE_WAIT` は呼び出しの間有効な定数を指す。
        if connected
            && unsafe { SetNamedPipeHandleState(handle, Some(&PIPE_WAIT), None, None) }.is_ok()
        {
            return Ok(());
        }
        if start.elapsed() > limit {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "索引役が応答しない",
            ));
        }
        sleep(POLL);
    }
}
