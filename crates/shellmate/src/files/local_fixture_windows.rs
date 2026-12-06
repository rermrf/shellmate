pub(crate) const SELECTION: [&str; 2] = ["notes.txt", "report.md"];
pub(crate) fn prepare(data: &std::path::Path) -> std::io::Result<()> {
    let root = data.join("files-local");
    std::fs::create_dir_all(root.join("Documents"))?;
    std::fs::create_dir_all(root.join("Projects"))?;
    std::fs::write(root.join("notes.txt"), "Local notes\n")?;
    std::fs::write(root.join("report.md"), "# Weekly report\n")
}
