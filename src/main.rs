//! 常駐して検索バーを出す、alcedo の本体。
//!
//! 使い方：alcedo [--quit]
//!
//! 起動済みのときは、その検索バーを開くか、`--quit` で終了させる。

#![windows_subsystem = "windows"]

mod ui;

use alcedo::engine::Engine;
use alcedo::priority::favor_speed;
use alcedo::updater::{self, Outside};
use alcedo::{release, remote};
use std::env;
use std::error::Error;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, OnceLock};
use std::thread::sleep;
use std::time::{Duration, Instant};
use ui::{bar, settings, shell, wide};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::{
    CreateMutexW, INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

const LONGEST_WAIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(50);

fn main() -> ExitCode {
    let name = env::var("ALCEDO_NAME").unwrap_or_else(|_| "alcedo".to_owned());
    match run(&name) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let text = wide(&format!("alcedo を起動できません。\n{error}"));
            // SAFETY: 渡した文字列は呼び出しの間有効である。
            unsafe {
                MessageBoxW(
                    Some(GetActiveWindow()),
                    PCWSTR(text.as_ptr()),
                    w!("alcedo"),
                    MB_ICONERROR,
                )
            };
            ExitCode::FAILURE
        }
    }
}

/// 起動から終了まで。
fn run(name: &str) -> Result<(), Box<dyn Error>> {
    let quit = env::args_os()
        .nth(1)
        .is_some_and(|argument| argument == "--quit");
    let start = Instant::now();
    let _alone = loop {
        if let Some(alone) = claim(name)? {
            break alone;
        }
        // SAFETY: 渡した文字列は呼び出しの間有効である。
        if let Ok(window) = unsafe { FindWindowW(bar::CLASS, &HSTRING::from(name)) } {
            return Ok(tell_running(window, quit)?);
        }
        if start.elapsed() > LONGEST_WAIT {
            return Err("起動済みの alcedo が応答しません。".into());
        }
        sleep(POLL);
    };
    if quit {
        return Ok(());
    }

    let folder = match env::var_os("ALCEDO_DATA_DIR") {
        Some(folder) => PathBuf::from(folder),
        None => PathBuf::from(
            env::var_os("LOCALAPPDATA").ok_or("環境変数 LOCALAPPDATA がありません。")?,
        )
        .join("rapiq"),
    };
    favor_speed()?;
    let engine = Arc::new(
        Engine::open(&folder).map_err(|e| format!("「{}」を読めません：{e}", folder.display()))?,
    );
    shell::initialize_window_thread();
    let bar = bar::Bar::create(engine.clone(), name, watch_releases())?;
    bar.use_hotkey(engine.settings().hotkey);
    if let Err(e) = remote::serve(name, engine.clone()) {
        bar.warn(&format!("alcedo-cli からの検索を受け付けられません：{e}"));
    }

    bar.refresh_apps();
    let (target, task) = (bar.target(), name.to_owned());
    let outside = Outside {
        pipe: format!(r"\\.\pipe\{name}"),
        launch: Box::new(move || shell::launch_indexer(&task)),
        updated: Box::new(move |changed| {
            target.post(if changed {
                bar::WM_CHANGED
            } else {
                bar::WM_UPDATED
            });
        }),
    };
    updater::start(engine, outside);

    let mut message = MSG::default();
    // SAFETY: 受け取り先は繰り返しの間有効である。
    unsafe {
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            if !settings::handles(&message) {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
    Ok(())
}

/// 起動の権利の取得。
///
/// 起動済みの alcedo があるときは `None` を返す。返したハンドルは、終了するまで保つ。
fn claim(name: &str) -> windows::core::Result<Option<OwnedHandle>> {
    // SAFETY: 渡した文字列は呼び出しの間有効で、作ったハンドルにはほかに所有者がいない。
    unsafe {
        let mutex = CreateMutexW(None, false, &HSTRING::from(format!("Local\\{name}")))?;
        let is_running = GetLastError() == ERROR_ALREADY_EXISTS;
        let mutex = OwnedHandle::from_raw_handle(mutex.0);
        Ok((!is_running).then_some(mutex))
    }
}

/// 起動済みの alcedo への合図。
///
/// `quit` のとき終了させ、終わるまで待つ。
fn tell_running(window: HWND, quit: bool) -> windows::core::Result<()> {
    // SAFETY: 受け取り先は呼び出しの間有効で、ウィンドウがなければ失敗するだけである。
    unsafe {
        let mut process = 0;
        GetWindowThreadProcessId(window, Some(&mut process));
        let _ = AllowSetForegroundWindow(process);
        if !quit {
            return PostMessageW(Some(window), bar::WM_OPEN, WPARAM(0), LPARAM(0));
        }
        let running = OpenProcess(PROCESS_SYNCHRONIZE, false, process)?;
        PostMessageW(Some(window), bar::WM_QUIT_APP, WPARAM(0), LPARAM(0))?;
        WaitForSingleObject(running, INFINITE);
    }
    Ok(())
}

/// 最新リリースの版の確認の開始。
///
/// 環境変数で、問い合わせ先（空なら調べない）と、待つ秒数を替えられる。
fn watch_releases() -> Arc<OnceLock<String>> {
    let address = env::var("ALCEDO_RELEASES").unwrap_or_else(|_| release::LATEST.to_owned());
    if address.is_empty() {
        return Arc::default();
    }
    let seconds = env::var("ALCEDO_RELEASES_DELAY").ok();
    let delay = seconds
        .and_then(|text| text.parse().ok())
        .map_or(release::DELAY, Duration::from_secs);
    release::watch(address, delay)
}
