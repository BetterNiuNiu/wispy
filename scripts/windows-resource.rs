// Shared build-time Windows resources; no additional build dependencies.
pub fn embed() {
    use std::{env, fs, path::PathBuf, process::Command};
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let icon = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap())
        .join("../settings/icons/icon.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let numbers = version.split('.').collect::<Vec<_>>().join(",");
    let name = env::var("CARGO_PKG_NAME").unwrap();
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let rc = out.join("wispy.rc");
    let res = out.join("wispy.res");
    fs::write(&rc, format!(r#"
1 ICON "{}"
1 VERSIONINFO
FILEVERSION {numbers},0
PRODUCTVERSION {numbers},0
FILEFLAGSMASK 0x3fL
FILEFLAGS 0
FILEOS 0x40004L
FILETYPE 1
BEGIN
 BLOCK "StringFileInfo"
 BEGIN
  BLOCK "040904b0"
  BEGIN
   VALUE "FileDescription", "Wispy {name}\0"
   VALUE "FileVersion", "{version}\0"
   VALUE "ProductName", "Wispy\0"
   VALUE "ProductVersion", "{version}\0"
   VALUE "OriginalFilename", "{name}.exe\0"
   VALUE "LegalCopyright", "GPL-3.0-or-later\0"
  END
 END
 BLOCK "VarFileInfo"
 BEGIN
  VALUE "Translation", 0x0409, 1200
 END
END
"#, icon.to_string_lossy().replace('\\', "/"))).unwrap();
    let compiler = env::var_os("RC").map(PathBuf::from).or_else(|| {
        let bin = PathBuf::from(env::var_os("ProgramFiles(x86)")?)
            .join("Windows Kits/10/bin");
        let mut versions: Vec<_> = fs::read_dir(bin).ok()?.filter_map(Result::ok)
            .map(|e| e.path().join("x64/rc.exe")).filter(|p| p.is_file()).collect();
        versions.sort();
        versions.pop()
    }).unwrap_or_else(|| PathBuf::from("rc.exe"));
    assert!(Command::new(compiler).arg("/nologo").arg("/fo").arg(&res).arg(&rc)
        .status().expect("Windows SDK resource compiler is required").success());
    println!("cargo:rustc-link-arg={}", res.display());
    println!("cargo:rustc-link-arg=/PDBALTPATH:%_PDB%");
}
