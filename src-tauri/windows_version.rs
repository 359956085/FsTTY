//! Keep numeric Windows versions and SemVer strings consistent for installer checks.
pub fn embed(binary: &str, internal: &str, product: &str, icon: Option<&[u8]>) {
    let output = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("missing OUT_DIR"));
    let icon_resource = if let Some(bytes) = icon {
        let path = output.join("desktop.ico");
        std::fs::write(&path, bytes).expect("cannot stage application icon");
        format!(
            r#"1 ICON "{}""#,
            path.display().to_string().replace('\\', "/")
        )
    } else {
        String::new()
    };
    let version = std::env::var("CARGO_PKG_VERSION").expect("缺少包版本");
    let numeric = version.split(['-', '+']).next().expect("包版本无效");
    let parts = numeric
        .split('.')
        .map(|part| part.parse::<u16>().expect("包版本必须为数字"))
        .collect::<Vec<_>>();
    assert_eq!(parts.len(), 3, "包版本必须包含主、次、修订版本");

    let resource = format!(
        r#"#pragma code_page(65001)
#include <windows.h>
{icon_resource}

1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "FsTTY\0"
      VALUE "FileDescription", "{product}\0"
      VALUE "FileVersion", "{version}\0"
      VALUE "InternalName", "{internal}\0"
      VALUE "OriginalFilename", "{internal}.exe\0"
      VALUE "ProductName", "{product}\0"
      VALUE "ProductVersion", "{version}\0"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x0409, 1200
  END
END
"#,
        major = parts[0],
        minor = parts[1],
        patch = parts[2],
    );
    let resource_path = output.join(format!("{binary}-version.rc"));
    std::fs::write(&resource_path, resource).expect("无法生成 Windows 版本资源");
    embed_resource::compile_for(resource_path, [binary], embed_resource::NONE)
        .manifest_required()
        .expect("无法编译 Windows 版本资源");
}
