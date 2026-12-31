//! マニフェスト、アイコン、バージョン情報の埋め込み。

fn main() {
    println!("cargo:rerun-if-changed=alcedo.manifest");
    println!("cargo:rerun-if-changed=assets/alcedo.ico");
    winresource::WindowsResource::new()
        .set_manifest_file("alcedo.manifest")
        .set_icon_with_id("assets/alcedo.ico", "1")
        .set("FileDescription", "alcedo")
        .compile()
        .expect("リソースを埋め込めない");
}
