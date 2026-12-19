//! Windows registry string values, read and written as UTF-16 through advapi32.
//!
//! `reg.exe` prints in the console code page, so parsing its output turns "José" into
//! "Jos\u{FFFD}"; writing that back would damage the value. These calls round-trip exactly.

use std::io;

/// A registry hive this module reads or writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Root {
    CurrentUser,
    LocalMachine,
}

/// The string types a value can have. `ExpandSz` holds unexpanded `%VARS%`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Sz,
    ExpandSz,
}

type Hkey = isize;

#[link(name = "advapi32")]
extern "system" {
    fn RegOpenKeyExW(key: Hkey, sub: *const u16, options: u32, sam: u32, out: *mut Hkey) -> i32;
    fn RegCreateKeyExW(
        key: Hkey,
        sub: *const u16,
        reserved: u32,
        class: *mut u16,
        options: u32,
        sam: u32,
        security: *const std::ffi::c_void,
        out: *mut Hkey,
        disposition: *mut u32,
    ) -> i32;
    fn RegQueryValueExW(
        key: Hkey,
        name: *const u16,
        reserved: *mut u32,
        kind: *mut u32,
        data: *mut u8,
        len: *mut u32,
    ) -> i32;
    fn RegSetValueExW(
        key: Hkey,
        name: *const u16,
        reserved: u32,
        kind: u32,
        data: *const u8,
        len: u32,
    ) -> i32;
    fn RegDeleteValueW(key: Hkey, name: *const u16) -> i32;
    fn RegDeleteTreeW(key: Hkey, sub: *const u16) -> i32;
    fn RegCloseKey(key: Hkey) -> i32;
}

const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_MORE_DATA: i32 = 234;
const KEY_QUERY_VALUE: u32 = 0x0001;
const KEY_SET_VALUE: u32 = 0x0002;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;

fn hive(root: Root) -> Hkey {
    match root {
        Root::CurrentUser => 0x8000_0001u32 as i32 as Hkey,
        Root::LocalMachine => 0x8000_0002u32 as i32 as Hkey,
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn check(code: i32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code))
    }
}

/// An open key, closed on drop.
struct Key(Hkey);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful open/create and is closed once.
        unsafe { RegCloseKey(self.0) };
    }
}

fn open(root: Root, subkey: &str, sam: u32) -> io::Result<Option<Key>> {
    let mut key: Hkey = 0;
    // SAFETY: `subkey` is NUL-terminated UTF-16 that outlives the call; `key` is a valid out
    // pointer.
    let code = unsafe { RegOpenKeyExW(hive(root), wide(subkey).as_ptr(), 0, sam, &mut key) };
    if code == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    check(code)?;
    Ok(Some(Key(key)))
}

/// The string value `name` (`None`: the key's default value) of `root\subkey`, with its type.
/// `Ok(None)` when the key or the value does not exist; any other failure, a value of another
/// type, or text that is not valid UTF-16 is an error, so callers never act on a guess.
pub fn read(root: Root, subkey: &str, name: Option<&str>) -> io::Result<Option<(Kind, String)>> {
    let Some(key) = open(root, subkey, KEY_QUERY_VALUE)? else {
        return Ok(None);
    };
    let name = name.map(wide);
    let name_ptr = name.as_ref().map_or(std::ptr::null(), |n| n.as_ptr());
    let mut buf: Vec<u16> = vec![0; 256];
    loop {
        let mut kind = 0u32;
        let mut len = (buf.len() * 2) as u32;
        // SAFETY: `buf` holds `len` writable bytes; the other pointers are valid or null.
        let code = unsafe {
            RegQueryValueExW(
                key.0,
                name_ptr,
                std::ptr::null_mut(),
                &mut kind,
                buf.as_mut_ptr().cast(),
                &mut len,
            )
        };
        match code {
            ERROR_FILE_NOT_FOUND => return Ok(None),
            ERROR_MORE_DATA => buf.resize(len as usize / 2 + 1, 0),
            _ => {
                check(code)?;
                let kind = match kind {
                    REG_SZ => Kind::Sz,
                    REG_EXPAND_SZ => Kind::ExpandSz,
                    other => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("registry value has type {other}, not a string"),
                        ))
                    }
                };
                let mut text = &buf[..len as usize / 2];
                while let [rest @ .., 0] = text {
                    text = rest;
                }
                let text = String::from_utf16(text)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                return Ok(Some((kind, text)));
            }
        }
    }
}

/// Set the string value `name` of `root\subkey`, creating the key if needed.
pub fn write(root: Root, subkey: &str, name: &str, kind: Kind, value: &str) -> io::Result<()> {
    let mut key: Hkey = 0;
    // SAFETY: valid NUL-terminated strings and out pointers; null class and security.
    check(unsafe {
        RegCreateKeyExW(
            hive(root),
            wide(subkey).as_ptr(),
            0,
            std::ptr::null_mut(),
            0,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut key,
            std::ptr::null_mut(),
        )
    })?;
    let key = Key(key);
    let data = wide(value);
    let kind = match kind {
        Kind::Sz => REG_SZ,
        Kind::ExpandSz => REG_EXPAND_SZ,
    };
    // SAFETY: `data` is `data.len() * 2` readable bytes, NUL terminator included.
    check(unsafe {
        RegSetValueExW(
            key.0,
            wide(name).as_ptr(),
            0,
            kind,
            data.as_ptr().cast(),
            (data.len() * 2) as u32,
        )
    })
}

/// Remove the value `name` of `root\subkey`; a value or key that is already gone is fine.
pub fn delete_value(root: Root, subkey: &str, name: &str) -> io::Result<()> {
    let Some(key) = open(root, subkey, KEY_SET_VALUE)? else {
        return Ok(());
    };
    // SAFETY: valid key handle and NUL-terminated name.
    match unsafe { RegDeleteValueW(key.0, wide(name).as_ptr()) } {
        ERROR_FILE_NOT_FOUND => Ok(()),
        code => check(code),
    }
}

/// Remove `root\subkey` and everything under it; a key that is already gone is fine.
pub fn delete_tree(root: Root, subkey: &str) -> io::Result<()> {
    // SAFETY: a predefined hive handle and a NUL-terminated subkey.
    match unsafe { RegDeleteTreeW(hive(root), wide(subkey).as_ptr()) } {
        ERROR_FILE_NOT_FOUND => Ok(()),
        code => check(code),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A throwaway key for one test, removed when the guard drops.
    pub(crate) struct TestKey(pub String);
    impl TestKey {
        pub fn new(test: &str) -> Self {
            TestKey(format!(r"Software\mid-test-{}-{test}", std::process::id()))
        }
    }
    impl Drop for TestKey {
        fn drop(&mut self) {
            let _ = delete_tree(Root::CurrentUser, &self.0);
        }
    }

    #[test]
    fn non_ascii_text_and_the_type_round_trip_exactly() {
        let key = TestKey::new("roundtrip");
        let value = r"C:\Users\José\bin;%USERPROFILE%\tools;C:\Users\Łukasz\😀";
        write(Root::CurrentUser, &key.0, "Path", Kind::ExpandSz, value).unwrap();
        assert_eq!(
            read(Root::CurrentUser, &key.0, Some("Path")).unwrap(),
            Some((Kind::ExpandSz, value.to_string()))
        );
        write(Root::CurrentUser, &key.0, "", Kind::Sz, "default").unwrap();
        assert_eq!(
            read(Root::CurrentUser, &key.0, None).unwrap(),
            Some((Kind::Sz, "default".to_string()))
        );
    }

    #[test]
    fn a_missing_key_or_value_reads_as_none_and_deletes_quietly() {
        let key = TestKey::new("missing");
        assert_eq!(read(Root::CurrentUser, &key.0, Some("Path")).unwrap(), None);
        write(Root::CurrentUser, &key.0, "Other", Kind::Sz, "x").unwrap();
        assert_eq!(read(Root::CurrentUser, &key.0, Some("Path")).unwrap(), None);
        delete_value(Root::CurrentUser, &key.0, "Path").unwrap();
        delete_value(Root::CurrentUser, &key.0, "Other").unwrap();
        assert_eq!(
            read(Root::CurrentUser, &key.0, Some("Other")).unwrap(),
            None
        );
    }
}
