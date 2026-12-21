//! Puts the icon and version details into the Windows exe.
fn main() {
    println!("cargo:rerun-if-changed=assets/icon/framepulse.ico");
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/icon/framepulse.ico")
        .set("ProductName", "FramePulse")
        .set("FileDescription", "FramePulse");
    res.compile().expect("could not add the icon to the exe");
}
