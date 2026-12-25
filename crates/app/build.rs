fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets");
    #[cfg(windows)]
    {
        // GPUI needs these, the tray does not. Loading them on first use keeps
        // them out of the process that runs all day.
        for library in ["d3d11", "dcomp", "dwrite", "dxgi"] {
            println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{library}.dll");
        }
        println!("cargo:rustc-link-arg-bins=delayimp.lib");

        winresource::WindowsResource::new()
            .set_icon("assets/icon.ico")
            .set("ProductName", "Wi-Fi Switcheroo")
            .set("FileDescription", "Wi-Fi Switcheroo")
            .compile()
            .expect("could not embed the icon; is the Windows SDK installed?");
    }
}
