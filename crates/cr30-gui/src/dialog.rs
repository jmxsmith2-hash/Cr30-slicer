//! The system's "open" and "save as" windows.
//!
//! On Windows these are the common dialogs. Elsewhere the desktop's own
//! helper program is run: zenity, or KDE's kdialog.
//!
//! Each call waits for the person. `Ok(None)` or an empty list means they
//! cancelled.

use std::path::PathBuf;

#[derive(Default)]
pub(crate) struct FileDialog {
    /// (description, extensions), the first being the one shown at the start.
    filters: Vec<(String, Vec<String>)>,
    /// Suggested name when saving.
    name: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Open,
    OpenMany,
    Save,
}

impl FileDialog {
    pub fn new() -> FileDialog {
        FileDialog::default()
    }

    pub fn add_filter(mut self, description: &str, extensions: &[&str]) -> FileDialog {
        self.filters.push((description.to_string(), extensions.iter().map(|e| e.to_string()).collect()));
        self
    }

    pub fn set_file_name(mut self, name: impl Into<String>) -> FileDialog {
        // Characters no file name may have would stop the dialog from opening.
        self.name = name.into().chars().map(|c| if "<>:\"/\\|?*".contains(c) || c.is_control() { '_' } else { c }).collect();
        self
    }

    pub fn pick_file(self) -> Result<Option<PathBuf>, String> {
        Ok(system::show(&self, Mode::Open)?.into_iter().next())
    }

    pub fn pick_files(self) -> Result<Vec<PathBuf>, String> {
        system::show(&self, Mode::OpenMany)
    }

    pub fn save_file(self) -> Result<Option<PathBuf>, String> {
        Ok(system::show(&self, Mode::Save)?.into_iter().next())
    }

    /// Each extension once, whatever its capitals, as `*.ext` patterns.
    #[cfg_attr(not(windows), allow(dead_code))]
    fn patterns(extensions: &[String]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for e in extensions {
            let p = format!("*.{}", e.to_ascii_lowercase());
            if !out.contains(&p) {
                out.push(p);
            }
        }
        out
    }
}

#[cfg(windows)]
mod system {
    use super::{FileDialog, Mode};
    use core::ffi::c_void;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;

    /// `OPENFILENAMEW` of commdlg.h.
    #[repr(C)]
    struct OpenFileName {
        size: u32,
        owner: *mut c_void,
        instance: *mut c_void,
        filter: *const u16,
        custom_filter: *mut u16,
        custom_filter_length: u32,
        filter_index: u32,
        file: *mut u16,
        file_length: u32,
        file_title: *mut u16,
        file_title_length: u32,
        initial_dir: *const u16,
        title: *const u16,
        flags: u32,
        file_offset: u16,
        file_extension: u16,
        default_extension: *const u16,
        custom_data: isize,
        hook: *const c_void,
        template_name: *const u16,
        reserved_pointer: *const c_void,
        reserved: u32,
        flags_ex: u32,
    }

    #[link(name = "comdlg32")]
    extern "system" {
        fn GetOpenFileNameW(ofn: *mut OpenFileName) -> i32;
        fn GetSaveFileNameW(ofn: *mut OpenFileName) -> i32;
        fn CommDlgExtendedError() -> u32;
    }
    #[link(name = "user32")]
    extern "system" {
        fn GetActiveWindow() -> *mut c_void;
    }

    const OVERWRITE_PROMPT: u32 = 0x2;
    const HIDE_READ_ONLY: u32 = 0x4;
    const NO_CHANGE_DIR: u32 = 0x8;
    const ALLOW_MULTISELECT: u32 = 0x200;
    const PATH_MUST_EXIST: u32 = 0x800;
    const FILE_MUST_EXIST: u32 = 0x1000;
    const EXPLORER: u32 = 0x0008_0000;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    /// Description and patterns in turn, each ended by a zero, with one more
    /// zero at the end.
    pub(super) fn filter_text(dialog: &FileDialog) -> Vec<u16> {
        let mut out = Vec::new();
        for (description, extensions) in &dialog.filters {
            out.extend(wide(description));
            out.extend(wide(&FileDialog::patterns(extensions).join(";")));
        }
        out.push(0);
        out
    }

    /// The chosen files. One comes as its whole path; several as the folder
    /// and then each name, each ended by a zero.
    pub(super) fn chosen(buffer: &[u16]) -> Vec<PathBuf> {
        let parts: Vec<OsString> = buffer.split(|&c| c == 0).take_while(|p| !p.is_empty()).map(OsString::from_wide).collect();
        match parts.as_slice() {
            [] => Vec::new(),
            [whole] => vec![whole.into()],
            [folder, names @ ..] => names.iter().map(|n| PathBuf::from(folder).join(n)).collect(),
        }
    }

    pub(super) fn show(dialog: &FileDialog, mode: Mode) -> Result<Vec<PathBuf>, String> {
        let filter = filter_text(dialog);
        // Saving "part" under a G-code filter gives "part.gcode".
        let extension = dialog.filters.first().and_then(|(_, e)| e.first()).map(|e| wide(&e.to_ascii_lowercase()));
        // Room for a few hundred selected files.
        let mut file = vec![0u16; 64 << 10];
        if mode == Mode::Save {
            for (slot, c) in file.iter_mut().zip(dialog.name.encode_utf16().take(250)) {
                *slot = c;
            }
        }
        let flags = EXPLORER
            | NO_CHANGE_DIR
            | HIDE_READ_ONLY
            | PATH_MUST_EXIST
            | match mode {
                Mode::Open => FILE_MUST_EXIST,
                Mode::OpenMany => FILE_MUST_EXIST | ALLOW_MULTISELECT,
                Mode::Save => OVERWRITE_PROMPT,
            };
        // SAFETY: the struct is plain data for which zero means "not used".
        let mut ofn: OpenFileName = unsafe { std::mem::zeroed() };
        ofn.size = std::mem::size_of::<OpenFileName>() as u32;
        // SAFETY: returns this thread's active window or null.
        ofn.owner = unsafe { GetActiveWindow() };
        ofn.filter = filter.as_ptr();
        ofn.filter_index = 1;
        ofn.file = file.as_mut_ptr();
        ofn.file_length = file.len() as u32;
        ofn.flags = flags;
        ofn.default_extension = extension.as_ref().map_or(std::ptr::null(), |e| e.as_ptr());
        // SAFETY: every pointer in `ofn` is to a buffer that lives through the
        // call, the text ones ending in zeros, and `file_length` is its size.
        let ok = unsafe {
            if mode == Mode::Save {
                GetSaveFileNameW(&mut ofn)
            } else {
                GetOpenFileNameW(&mut ofn)
            }
        };
        if ok != 0 {
            return Ok(chosen(&file));
        }
        // SAFETY: no arguments. Zero means the person cancelled.
        match unsafe { CommDlgExtendedError() } {
            0 => Ok(Vec::new()),
            0x3003 => Err("too many files picked at once: pick fewer, or drag them onto the window".into()),
            code => Err(format!("Windows couldn't show the file window (error {code:#x})")),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn filter_and_result_texts() {
            let d = FileDialog::new().add_filter("Models", &["stl", "STL", "3mf"]).add_filter("All G-code", &["gcode"]);
            assert_eq!(String::from_utf16(&filter_text(&d)).unwrap(), "Models\0*.stl;*.3mf\0All G-code\0*.gcode\0\0");
            assert_eq!(chosen(&wide("C:\\a\\one.stl\0")), [PathBuf::from("C:\\a\\one.stl")]);
            assert_eq!(chosen(&wide("C:\\a\0one.stl\0two.stl\0")), [PathBuf::from("C:\\a\\one.stl"), PathBuf::from("C:\\a\\two.stl")]);
            assert!(chosen(&[0, 0]).is_empty());
            assert_eq!(std::mem::size_of::<OpenFileName>(), if cfg!(target_pointer_width = "64") { 152 } else { 88 });
        }
    }
}

#[cfg(not(windows))]
mod system {
    use super::{FileDialog, Mode};
    use std::path::PathBuf;
    use std::process::Command;

    /// Both capitalisations, since file names here tell them apart.
    fn patterns(extensions: &[String]) -> String {
        extensions.iter().map(|e| format!("*.{e}")).collect::<Vec<_>>().join(" ")
    }

    pub(super) fn zenity(dialog: &FileDialog, mode: Mode) -> Vec<String> {
        let mut args = vec!["--file-selection".to_string()];
        match mode {
            Mode::Open => {}
            Mode::OpenMany => args.extend(["--multiple".into(), "--separator=\n".into()]),
            Mode::Save => {
                args.extend(["--save".into(), "--confirm-overwrite".into()]);
                if !dialog.name.is_empty() {
                    args.push(format!("--filename={}", dialog.name));
                }
            }
        }
        for (description, extensions) in &dialog.filters {
            args.push(format!("--file-filter={description} | {}", patterns(extensions)));
        }
        args
    }

    pub(super) fn kdialog(dialog: &FileDialog, mode: Mode) -> Vec<String> {
        let start = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        let filters = dialog.filters.iter().map(|(d, e)| format!("{} | {d}", patterns(e))).collect::<Vec<_>>().join("\n");
        match mode {
            Mode::Open => vec!["--getopenfilename".into(), start, filters],
            Mode::OpenMany => vec!["--multiple".into(), "--separate-output".into(), "--getopenfilename".into(), start, filters],
            Mode::Save => vec!["--getsavefilename".into(), format!("{start}/{}", dialog.name), filters],
        }
    }

    pub(super) fn show(dialog: &FileDialog, mode: Mode) -> Result<Vec<PathBuf>, String> {
        for (program, args) in [("zenity", zenity(dialog, mode)), ("kdialog", kdialog(dialog, mode))] {
            match Command::new(program).args(args).output() {
                Ok(out) if out.status.success() => {
                    let text = String::from_utf8_lossy(&out.stdout);
                    return Ok(text.lines().filter(|l| !l.is_empty()).map(PathBuf::from).collect());
                }
                // Cancelled.
                Ok(out) if out.status.code() == Some(1) => return Ok(Vec::new()),
                Ok(out) => return Err(format!("{program}: {}", String::from_utf8_lossy(&out.stderr).trim())),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(format!("{program}: {e}")),
            }
        }
        Err("no file window available: install zenity or kdialog, or drag files onto the window".into())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn helper_arguments() {
            let d = FileDialog::new().add_filter("Models", &["stl", "STL"]).set_file_name("a/b:c.gcode");
            assert_eq!(d.name, "a_b_c.gcode");
            assert_eq!(zenity(&d, Mode::Save), ["--file-selection", "--save", "--confirm-overwrite", "--filename=a_b_c.gcode", "--file-filter=Models | *.stl *.STL"]);
            assert_eq!(zenity(&d, Mode::OpenMany)[1], "--multiple");
            assert_eq!(kdialog(&d, Mode::Open)[2], "*.stl *.STL | Models");
        }
    }
}
