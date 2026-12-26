fn main() {
    println!("cargo:rerun-if-changed=assets/icon/app.ico");
    #[cfg(windows)]
    {
        // Gives the .exe, its shortcuts and Explorer the application icon.
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("assets/icon/app.ico");
        resource.compile().expect("could not embed the application icon");
    }
}
