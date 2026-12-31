//! AI エージェントに渡すスキルの定義。

use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};

const TEMPLATE: &str = include_str!("SKILL.md");

/// 版とハッシュ値を入れたスキルの定義（`SKILL.md` の中身）。
///
/// ハッシュ値は、版とハッシュ値の行を除いた中身から求める。
/// 中身が同じなら、alcedo の版が違っても同じ値になる。
pub fn text(version: &str) -> String {
    let template = TEMPLATE.replace('\r', "");
    let content: String = template
        .split_inclusive('\n')
        .filter(|line| !line.contains("{version}") && !line.contains("{hash}"))
        .collect();
    template
        .replace("{version}", version)
        .replace("{hash}", &digest(&content))
}

/// SHA-256 のハッシュ値。
fn digest(text: &str) -> String {
    let mut hash = [0u8; 32];
    // SAFETY: 入力と受け取り先の長さは、それぞれのスライスが持つ。
    let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, text.as_bytes(), &mut hash) };
    assert!(status.is_ok(), "ハッシュ値を求められない：{status:?}");
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line<'t>(text: &'t str, key: &str) -> &'t str {
        let mut lines = text.lines().map(str::trim);
        lines.find_map(|line| line.strip_prefix(key)).unwrap()
    }

    #[test]
    fn cli_4_the_hash_ignores_the_version() {
        let (old, new) = (text("1.0.0"), text("2.0.0"));
        assert!(old.starts_with("---\nname: alcedo\n"), "{old}");
        assert_eq!(line(&old, "version: "), "\"1.0.0\"");
        assert_eq!(line(&new, "version: "), "\"2.0.0\"");
        assert_eq!(line(&old, "hash: "), line(&new, "hash: "));
        assert_eq!(line(&old, "hash: ").len(), 64);
        assert!(!old.contains("{version}") && !old.contains("{hash}") && !old.contains('\r'));
    }

    #[test]
    fn cli_4_the_hash_is_sha_256() {
        assert_eq!(
            digest("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
