fn main() {
    println!("cargo:rerun-if-changed=assets/REEMaker.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut r = winresource::WindowsResource::new();
        r.set_icon("assets/REEMaker.ico")
            .set("ProductName", "REEMaker")
            .set("FileDescription", "REEMaker, foliotage de procédures d'essai")
            .set("LegalCopyright", "Grégory WENTZEL, GPL 3.0")
            .set_language(0x040C);
        if let Err(e) = r.compile() {
            println!("cargo:warning=icône non incorporée : {e}");
        }
    }
}
