//! マニフェスト、アイコン、バージョン情報の埋め込み。

fn main() {
    println!("cargo:rerun-if-changed=rapiq.manifest");
    println!("cargo:rerun-if-changed=assets/rapiq.ico");
    winresource::WindowsResource::new()
        .set_manifest_file("rapiq.manifest")
        .set_icon_with_id("assets/rapiq.ico", "1")
        .set("FileDescription", "rapiq")
        .compile()
        .expect("リソースを埋め込めない");
}
