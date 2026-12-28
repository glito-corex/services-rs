// Intègre l'icône et les informations de version dans l'exécutable.
fn main() {
    // Texte du fichier LICENSE (s'il existe) intégré à l'exécutable pour la page Infos.
    println!("cargo:rerun-if-changed=LICENSE");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("license.txt");
    std::fs::write(out, std::fs::read_to_string("LICENSE").unwrap_or_default()).expect("license.txt");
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
