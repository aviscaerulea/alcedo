//! 常駐して検索バーを出す、rapiq の本体。
//!
//! 使い方：rapiq [--quit]
//!
//! 起動済みのときは、その検索バーを開くか、`--quit` で終了させる。

#![windows_subsystem = "windows"]

mod ui;

use rapiq::engine::Engine;
use rapiq::priority::favor_speed;
use rapiq::updater::{self, Outside};
use std::env;
use std::error::Error;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use ui::{bar, settings, shell, wide};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE, LPARAM, WPARAM};
use windows::Win32::System::Threading::{
    CreateMutexW, INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

fn main() -> ExitCode {
    let name = env::var("RAPIQ_NAME").unwrap_or_else(|_| "rapiq".to_owned());
    match run(&name) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let text = wide(&format!("rapiq を起動できません。\n{error}"));
            // SAFETY: 渡した文字列は呼び出しの間有効である。
            unsafe {
                MessageBoxW(
                    Some(GetActiveWindow()),
                    PCWSTR(text.as_ptr()),
                    w!("rapiq"),
                    MB_ICONERROR,
                )
            };
            ExitCode::FAILURE
        }
    }
}

/// 起動から終了まで。
fn run(name: &str) -> Result<(), Box<dyn Error>> {
    let quit = env::args()
        .nth(1)
        .is_some_and(|argument| argument == "--quit");
    // SAFETY: 渡した文字列は呼び出しの間有効である。
    let running = unsafe {
        let _alone: HANDLE = CreateMutexW(None, false, &HSTRING::from(format!("Local\\{name}")))?;
        GetLastError() == ERROR_ALREADY_EXISTS
    };
    if running {
        return Ok(tell_running(name, quit)?);
    }
    if quit {
        return Ok(());
    }

    let folder = match env::var_os("RAPIQ_DATA_DIR") {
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
    shell::initialize();
    let bar = bar::Bar::create(engine.clone(), name)?;
    bar.use_hotkey(engine.settings().hotkey);

    let (target, apps) = (bar.target(), engine.clone());
    std::thread::spawn(move || {
        shell::initialize();
        refresh_apps(&apps);
        target.post(bar::WM_UPDATED);
    });
    let (apps, task) = (engine.clone(), name.to_owned());
    let outside = Outside {
        pipe: format!(r"\\.\pipe\{name}"),
        launch: Box::new(move || shell::launch_indexer(&task)),
        updated: Box::new(move || {
            shell::initialize();
            refresh_apps(&apps);
            target.post(bar::WM_UPDATED);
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

/// 起動済みの rapiq への合図。
///
/// `quit` のとき終了させ、終わるまで待つ。
fn tell_running(name: &str, quit: bool) -> windows::core::Result<()> {
    // SAFETY: 渡した文字列と受け取り先は呼び出しの間有効である。
    unsafe {
        let window = FindWindowW(bar::CLASS, &HSTRING::from(name))?;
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

/// アプリの一覧の読み直し。
fn refresh_apps(engine: &Engine) {
    if let Ok(apps) = shell::list_apps() {
        engine.set_apps(apps);
    }
}
