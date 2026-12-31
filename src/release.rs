//! 最新リリースの版の確認。

use std::ffi::c_void;
use std::io;
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::Duration;
use windows::Win32::Networking::WinHttp::*;
use windows::core::{HSTRING, PCWSTR, w};

/// 動いている版。
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// 最新のリリースのページ。開くと、その版のページへ転送される。
pub const LATEST: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases/latest");

/// 起動してから確認するまでの時間。サインインの直後は、ネットワークにつながっていないことがある。
pub const DELAY: Duration = Duration::from_secs(60);

const TIMEOUT: i32 = 10_000;
const LONGEST_LOCATION: usize = 2048;

/// 最新の版の、1 回だけの確認。
///
/// `delay` の後に別のスレッドで `address` を調べ、動いている版と違うときだけ、戻り値に最新の版を入れる。
pub fn watch(address: String, delay: Duration) -> Arc<OnceLock<String>> {
    let latest = Arc::<OnceLock<String>>::default();
    let found = latest.clone();
    thread::spawn(move || {
        thread::sleep(delay);
        if let Ok(location) = location(&address)
            && let Some(version) = different(&location, CURRENT)
        {
            let _ = found.set(version);
        }
    });
    latest
}

/// 版を示すメニューの項目の文字列。
pub fn title(latest: Option<&str>) -> String {
    match latest {
        Some(latest) => format!("alcedo v{CURRENT}（最新リリースは v{latest}）"),
        None => format!("alcedo v{CURRENT}"),
    }
}

/// 版を示すメニューの項目を選んだときに開くページ。
pub fn page(latest: Option<&str>) -> &'static str {
    match latest {
        Some(_) => LATEST,
        None => env!("CARGO_PKG_REPOSITORY"),
    }
}

/// 転送先の URL が示す版のうち、`current` と違うもの。
fn different(location: &str, current: &str) -> Option<String> {
    let (_, version) = location.rsplit_once("/tag/v")?;
    let is_version = version.starts_with(|c: char| c.is_ascii_digit())
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'));
    (is_version && version != current).then(|| version.to_owned())
}

/// 使い終えたときに閉じる、WinHTTP のハンドル。
struct Handle(*mut c_void);

impl Handle {
    /// 作ったばかりのハンドルの受け取り。
    fn new(handle: *mut c_void) -> io::Result<Self> {
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Handle(handle))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: 自分だけが持つハンドルを、ここで 1 回だけ閉じる。
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

/// ページの転送先の URL。転送はたどらない。
fn location(address: &str) -> io::Result<String> {
    let wrong = || io::Error::from(io::ErrorKind::InvalidInput);
    let (scheme, rest) = address.split_once("://").ok_or_else(wrong)?;
    let (host, path) = rest.split_once('/').ok_or_else(wrong)?;
    let is_secure = scheme == "https";
    let (host, port) = match host.split_once(':') {
        Some((host, port)) => (host, port.parse().map_err(|_| wrong())?),
        None => (host, if is_secure { 443 } else { 80 }),
    };
    let flags = if is_secure {
        WINHTTP_FLAG_SECURE
    } else {
        WINHTTP_OPEN_REQUEST_FLAGS(0)
    };
    let mut text = vec![0u16; LONGEST_LOCATION];
    let mut length = size_of_val(&text[..]) as u32;
    // SAFETY: 文字列と受け取り先は呼び出しの間有効で、ハンドルは作った順の逆に閉じる。
    unsafe {
        let session = Handle::new(WinHttpOpen(
            w!("alcedo"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            None,
            None,
            0,
        ))?;
        WinHttpSetTimeouts(session.0, TIMEOUT, TIMEOUT, TIMEOUT, TIMEOUT)?;
        let connection = Handle::new(WinHttpConnect(session.0, &HSTRING::from(host), port, 0))?;
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            w!("HEAD"),
            &HSTRING::from(format!("/{path}")),
            None,
            None,
            std::ptr::null::<PCWSTR>(),
            flags,
        ))?;
        WinHttpSetOption(
            Some(request.0),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes()),
        )?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_LOCATION,
            None,
            Some(text.as_mut_ptr().cast()),
            &mut length,
            std::ptr::null_mut(),
        )?;
    }
    text.truncate(length as usize / size_of::<u16>());
    Ok(String::from_utf16_lossy(&text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Instant;

    /// 決まった返答をする、GitHub の偽物。問い合わせの先頭の行を送る。
    fn server(reply: &'static str) -> (String, Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, requests) = channel();
        thread::spawn(move || {
            for client in listener.incoming() {
                let mut client = client.unwrap();
                let mut bytes = [0; 4096];
                let length = client.read(&mut bytes).unwrap();
                let request = String::from_utf8_lossy(&bytes[..length]).into_owned();
                let _ = sender.send(request.lines().next().unwrap_or_default().to_owned());
                let _ = client.write_all(reply.as_bytes());
            }
        });
        (
            format!("http://{address}/me/alcedo/releases/latest"),
            requests,
        )
    }

    const MOVED: &str = "HTTP/1.1 302 Found\r\nLocation: https://example.test/me/alcedo/releases/tag/v99.0.1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    const MISSING: &str =
        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

    #[test]
    fn set_14_only_a_different_version_is_shown() {
        let different = |location: &str| different(location, "1.0.0");
        let page = "https://example.test/me/alcedo/releases";
        assert_eq!(
            different(&format!("{page}/tag/v1.1.0")).as_deref(),
            Some("1.1.0")
        );
        assert_eq!(
            different(&format!("{page}/tag/v0.9.0")).as_deref(),
            Some("0.9.0")
        );
        assert_eq!(different(&format!("{page}/tag/v1.0.0")), None);
        assert_eq!(different(&format!("{page}/tag/v")), None);
        assert_eq!(different(&format!("{page}/tag/v1.1.0 &x")), None);
        assert_eq!(different(page), None);
        assert_eq!(title(None), format!("alcedo v{CURRENT}"));
        assert_eq!(
            title(Some("0.9.0")),
            format!("alcedo v{CURRENT}（最新リリースは v0.9.0）")
        );
    }

    #[test]
    fn set_14_asks_once_after_the_delay() {
        assert_eq!(DELAY, Duration::from_secs(60));
        let (address, requests) = server(MOVED);
        let delay = Duration::from_millis(300);
        let start = Instant::now();
        let latest = watch(address, delay);
        let request = requests.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(start.elapsed() >= delay);
        assert_eq!(request, "HEAD /me/alcedo/releases/latest HTTP/1.1");
        while latest.get().is_none() && start.elapsed() < Duration::from_secs(20) {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(latest.get().map(String::as_str), Some("99.0.1"));
        assert!(requests.recv_timeout(Duration::from_millis(500)).is_err());
    }

    #[test]
    fn set_14_failures_are_silent() {
        let (missing, _requests) = server(MISSING);
        assert!(location(&missing).is_err());
        let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr();
        let closed = format!("http://{}/x", closed.unwrap());
        assert!(location(&closed).is_err());
        assert!(location("nowhere").is_err());
    }

    #[test]
    fn set_15_opens_the_latest_release_only_when_it_differs() {
        assert_eq!(page(None), env!("CARGO_PKG_REPOSITORY"));
        assert_eq!(page(Some("9.9.9")), LATEST);
        assert!(LATEST.ends_with("/alcedo/releases/latest"));
    }
}
