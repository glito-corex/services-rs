// Intègre l'icône et les informations de version dans l'exécutable.
fn main() {
    println!("cargo:rerun-if-changed=icon/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("icon/icon.ico");
        res.set("ProductName", "HyperServices");
        res.set("FileDescription", "HyperServices - gestionnaire de services Windows");
        res.set("InternalName", "HyperServices");
        res.set("OriginalFilename", "hyperservices.exe");
        res.compile().expect("échec de l'intégration de l'icône");
    }
}
