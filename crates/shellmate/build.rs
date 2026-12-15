fn main() {
    println!("cargo:rerun-if-changed=../../windows/Shellmate.ico");
    println!("cargo:rerun-if-changed=../../windows/Shellmate.rc");
    // GPUI renders nested views on the main thread. Reserve headroom for
    // unoptimized AI / settings / replay views, including cross-built previews.
    // This is a virtual reservation, not a request to commit the whole stack.
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
            Ok("msvc") => println!("cargo:rustc-link-arg-bin=shellmate=/STACK:8388608"),
            Ok("gnu") => println!("cargo:rustc-link-arg-bin=shellmate=-Wl,--stack,8388608"),
            _ => {}
        }
    }
    #[cfg(windows)]
    embed_resource::compile(
        "../../windows/Shellmate.rc",
        embed_resource::ParamsIncludeDirs(["../../windows"]),
    )
    .manifest_required()
    .expect("Windows application icon resource");
}
