// Intègre l'icône dans l'exécutable (visible dans l'explorateur et la barre des tâches).
fn main() {
    println!("cargo:rerun-if-changed=icon/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("icon/icon.ico");
        res.compile().expect("échec de l'intégration de l'icône");
    }
}
