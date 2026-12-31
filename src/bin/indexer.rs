//! 管理者権限でドライブを読み、本体へ送る索引役。
//!
//! 使い方：alcedo-indexer <本体が待ち受ける名前付きパイプ>

#![windows_subsystem = "windows"]

use alcedo::{protocol, volume};
use std::fs::OpenOptions;
use std::io::{self, BufReader, BufWriter};
use std::os::windows::fs::OpenOptionsExt;
use std::process::ExitCode;
use windows::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION;
use windows::Win32::System::Threading::{
    GetCurrentProcess, PROCESS_MODE_BACKGROUND_BEGIN, SetPriorityClass,
};

fn main() -> ExitCode {
    let Some(pipe) = std::env::args()
        .nth(1)
        .filter(|p| p.starts_with(r"\\.\pipe\"))
    else {
        return ExitCode::from(2);
    };
    match serve(&pipe) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

/// 依頼の受け取りと返答。
fn serve(pipe: &str) -> io::Result<()> {
    // SAFETY: 自分のプロセスの優先度を変えるだけで、ポインタを渡さない。
    unsafe { SetPriorityClass(GetCurrentProcess(), PROCESS_MODE_BACKGROUND_BEGIN) }
        .map_err(io::Error::other)?;
    let pipe = OpenOptions::new()
        .read(true)
        .write(true)
        .security_qos_flags(SECURITY_IDENTIFICATION.0)
        .open(pipe)?;
    let requests = protocol::read_requests(&mut BufReader::new(&pipe))?;
    volume::answer(&requests, &mut BufWriter::with_capacity(1 << 20, &pipe))
}
