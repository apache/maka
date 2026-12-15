//! Android's shared runtime supports both 4 KB and 16 KB page sizes, and
//! packs its dynamic relocations.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        // Both LOAD segments and the end of RELRO must support 16 KB pages,
        // including builds with older NDKs whose linker defaults to 4 KB.
        println!("cargo:rustc-link-arg-cdylib=-Wl,-z,max-page-size=16384");
        println!("cargo:rustc-link-arg-cdylib=-Wl,-z,common-page-size=16384");
        // Vtables and static tables give the library about a hundred
        // thousand relative relocations, which lld stores in a full ELF
        // entry each unless asked to pack them. Android's loader reads the
        // packed `android` format from API 23, below the runtime's minimum
        // (26); `android+relr` would need API 28.
        println!("cargo:rustc-link-arg-cdylib=-Wl,--pack-dyn-relocs=android");
    }
}
