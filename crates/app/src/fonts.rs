//! Where Google Sans Flex and Material Symbols may be installed beside the
//! app when the system has none of its own.

use std::path::{Path, PathBuf};

/// Our own folder name first, then the sibling apps that ship the same two
/// faces.
const NAMES: [&str; 4] = [
    "plulistentogether",
    "pluscreentime",
    "plusysmon",
    "swiftify",
];

/// `PLT_FONT_DIR` (a single folder, for local experiments) comes first, then
/// `<exe dir>/fonts` (the Windows package), then the install prefix, the
/// user's data folder and the system ones.
pub fn font_dirs() -> Vec<PathBuf> {
    let exe = std::env::current_exe().ok();
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")));
    let extra = std::env::var_os("PLT_FONT_DIR").map(PathBuf::from);
    font_dirs_for(exe.as_deref(), data_home.as_deref(), extra.as_deref())
}

pub fn font_dirs_for(
    exe: Option<&Path>,
    data_home: Option<&Path>,
    extra: Option<&Path>,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    dirs.extend(extra.map(Path::to_path_buf));
    if let Some(exe_dir) = exe.and_then(Path::parent) {
        dirs.push(exe_dir.join("fonts"));
        if let Some(prefix) = exe_dir.parent() {
            dirs.extend(
                NAMES
                    .iter()
                    .map(|n| prefix.join("share").join(n).join("fonts")),
            );
        }
    }
    if let Some(data_home) = data_home {
        dirs.extend(NAMES.iter().map(|n| data_home.join(n).join("fonts")));
    }
    for prefix in ["/usr/local/share", "/usr/share"] {
        dirs.extend(
            NAMES
                .iter()
                .map(|n| Path::new(prefix).join(n).join("fonts")),
        );
    }
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exe_dir_fonts_come_first() {
        let exe = Path::new("/opt/app/bin/plulistentogether");
        let dirs = font_dirs_for(Some(exe), Some(Path::new("/home/u/.local/share")), None);
        assert_eq!(dirs[0], Path::new("/opt/app/bin/fonts"));
        assert_eq!(dirs[1], Path::new("/opt/app/share/plulistentogether/fonts"));
        assert!(dirs.contains(&PathBuf::from("/home/u/.local/share/plusysmon/fonts")));
        assert!(dirs.contains(&PathBuf::from("/usr/share/pluscreentime/fonts")));
    }

    #[test]
    fn env_override_beats_everything() {
        let dirs = font_dirs_for(
            Some(Path::new("/opt/app/plulistentogether.exe")),
            None,
            Some(Path::new("/tmp/fonts")),
        );
        assert_eq!(dirs[0], Path::new("/tmp/fonts"));
        assert_eq!(dirs[1], Path::new("/opt/app/fonts"));
    }
}
