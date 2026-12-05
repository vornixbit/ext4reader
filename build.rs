fn main() {
    println!("cargo:rerun-if-changed=assets/ext4reader.ico");
    println!("cargo:rerun-if-changed=build.rs");

    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/ext4reader.ico");
    res.set("ProductName", "ext4reader");
    res.set(
        "FileDescription",
        "ext4reader - read-only ext2/ext3/ext4 browser",
    );
    res.set("LegalCopyright", "MIT License");
    res.set("OriginalFilename", "ext4reader.exe");
    if let Err(error) = res.compile() {
        panic!("failed to compile Windows resources: {error}");
    }
}
