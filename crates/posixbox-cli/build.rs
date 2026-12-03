fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set("ProductName", "posixbox");
        res.set(
            "FileDescription",
            "POSIX-compatible command-line utilities for Windows",
        );
        res.set("CompanyName", "1155dosilicon");
        res.set("LegalCopyright", "Copyright (c) 1155dosilicon");
        res.compile().expect("failed to compile Windows resources");
    }
}
