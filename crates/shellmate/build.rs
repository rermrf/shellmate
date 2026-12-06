fn main() {
    println!("cargo:rerun-if-changed=../../windows/Shellmate.ico");
    println!("cargo:rerun-if-changed=../../windows/Shellmate.rc");
    #[cfg(windows)]
    embed_resource::compile(
        "../../windows/Shellmate.rc",
        embed_resource::ParamsIncludeDirs(["../../windows"]),
    )
    .manifest_required()
    .expect("Windows application icon resource");
}
