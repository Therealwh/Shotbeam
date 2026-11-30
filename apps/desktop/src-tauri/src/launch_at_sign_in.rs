use std::{ffi::OsString, io, os::windows::ffi::OsStrExt, path::Path};
use tauri::AppHandle;
use winreg::{
    RegKey,
    enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE},
    types::ToRegValue,
};

use crate::desktop::ErrorCode;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

#[tauri::command]
pub(crate) async fn get_launch_at_sign_in(app: AppHandle) -> Result<bool, ErrorCode> {
    tauri::async_runtime::spawn_blocking(move || {
        let registration = Registration::current_user(RUN_KEY, &app.config().identifier);
        std::env::current_exe()
            .and_then(|exe| registration.is_enabled(&exe))
            .map_err(registry_error)
    })
    .await
    .map_err(|_| ErrorCode::LaunchAtSignInFailed)?
}

#[tauri::command]
pub(crate) async fn set_launch_at_sign_in(
    app: AppHandle,
    enabled: bool,
) -> Result<bool, ErrorCode> {
    tauri::async_runtime::spawn_blocking(move || {
        let registration = Registration::current_user(RUN_KEY, &app.config().identifier);
        let result = if enabled {
            std::env::current_exe().and_then(|exe| registration.enable(&exe))
        } else {
            registration.disable()
        };
        result.map(|()| enabled).map_err(registry_error)
    })
    .await
    .map_err(|_| ErrorCode::LaunchAtSignInFailed)?
}

fn registry_error(error: io::Error) -> ErrorCode {
    eprintln!("Launch at sign-in setting failed: {error}");
    ErrorCode::LaunchAtSignInFailed
}

struct Registration<'a> {
    root: RegKey,
    key_path: &'a str,
    value_name: &'a str,
}

impl<'a> Registration<'a> {
    fn current_user(key_path: &'a str, value_name: &'a str) -> Self {
        Self {
            root: RegKey::predef(HKEY_CURRENT_USER),
            key_path,
            value_name,
        }
    }

    fn is_enabled(&self, exe: &Path) -> io::Result<bool> {
        let value = self
            .root
            .open_subkey_with_flags(self.key_path, KEY_QUERY_VALUE)
            .and_then(|key| key.get_raw_value(self.value_name));
        match value {
            // Compare both the registry type and the exact quoted UTF-16 command.
            Ok(value) => Ok(run_command(exe).is_ok_and(|command| value == command.to_reg_value())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn enable(&self, exe: &Path) -> io::Result<()> {
        let command = run_command(exe)?;
        let (key, _) = self
            .root
            .create_subkey_with_flags(self.key_path, KEY_SET_VALUE)?;
        key.set_value(self.value_name, &command)
    }

    fn disable(&self) -> io::Result<()> {
        let result = self
            .root
            .open_subkey_with_flags(self.key_path, KEY_SET_VALUE)
            .and_then(|key| key.delete_value(self.value_name));
        match result {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

fn run_command(exe: &Path) -> io::Result<OsString> {
    // Windows file names cannot contain a double quote. Quote the entire path
    // as one argument and preserve the native path encoding for REG_SZ.
    let mut command = OsString::from("\"");
    command.push(exe);
    command.push("\"");
    // Windows documents a 260-character command line limit for Run entries.
    if command.encode_wide().count() > 260 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Executable path exceeds the Windows Run command line limit",
        ));
    }
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;
    use winreg::enums::{REG_EXPAND_SZ, REG_SZ};

    const APP_ID: &str = "app.shotbeam.desktop.test";

    struct Fixture(String);

    impl Fixture {
        fn new() -> io::Result<Self> {
            let unique = tempfile::tempdir()?;
            Ok(Self(format!(
                r"Software\ShotbeamAutostartTest-{}",
                unique.path().file_name().unwrap().to_string_lossy()
            )))
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey(&self.0);
        }
    }

    #[test]
    fn rejects_a_command_longer_than_the_run_limit() {
        let path = format!(r"C:\{}\shotbeam.exe", "a".repeat(250));
        let error = run_command(Path::new(&path)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn reports_enabled_only_for_the_current_exe_command_and_registry_type() -> io::Result<()> {
        let path = Fixture::new()?;
        let registration = Registration::current_user(&path.0, APP_ID);
        let (key, _) = registration
            .root
            .create_subkey_with_flags(&path.0, KEY_SET_VALUE)?;
        let exe = Path::new(r"C:\Program Files\Shotbeam\shotbeam.exe");
        let command = r#""C:\Program Files\Shotbeam\shotbeam.exe""#;

        key.set_value(APP_ID, &r#""C:\Old Shotbeam\shotbeam.exe""#)?;
        assert!(
            !registration.is_enabled(exe)?,
            "stale path must be disabled"
        );

        let mut wrong_type = command.to_reg_value();
        wrong_type.vtype = REG_EXPAND_SZ;
        key.set_raw_value(APP_ID, &wrong_type)?;
        assert!(
            !registration.is_enabled(exe)?,
            "wrong type must be disabled"
        );

        key.set_value(APP_ID, &command)?;
        assert!(
            registration.is_enabled(exe)?,
            "matching REG_SZ must be enabled"
        );
        Ok(())
    }

    #[test]
    fn registers_a_quoted_command_and_removes_only_the_named_value() -> io::Result<()> {
        const NEIGHBOR: &str = "other.application";
        let path = Fixture::new()?;
        let registration = Registration::current_user(&path.0, APP_ID);
        let exe = Path::new(r"C:\Program Files\Shotbeam Тест\shotbeam.exe");
        assert!(!registration.is_enabled(exe)?);
        registration.disable()?;
        assert!(matches!(
            registration.root.open_subkey(&path.0),
            Err(ref error) if error.kind() == io::ErrorKind::NotFound
        ));

        registration.enable(exe)?;
        assert!(registration.is_enabled(exe)?);
        let key = registration
            .root
            .open_subkey_with_flags(&path.0, KEY_QUERY_VALUE | KEY_SET_VALUE)?;
        assert_eq!(key.get_raw_value(APP_ID)?.vtype, REG_SZ);
        assert_eq!(
            key.get_value::<OsString, _>(APP_ID)?,
            OsString::from(r#""C:\Program Files\Shotbeam Тест\shotbeam.exe""#)
        );
        key.set_value(NEIGHBOR, &"untouched")?;
        registration.disable()?;
        registration.disable()?;
        assert!(!registration.is_enabled(exe)?);
        assert_eq!(key.get_value::<String, _>(NEIGHBOR)?, "untouched");
        drop(key);
        registration.root.delete_subkey(&path.0)?;
        Ok(())
    }
}
