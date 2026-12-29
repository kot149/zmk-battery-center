use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::core::Result;
use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

pub(super) fn restore_missing_entry(name: &str) -> Result<()> {
    restore(name, CURRENT_USER, LOCAL_MACHINE)
}

fn restore(name: &str, user: &Key, machine: &Key) -> Result<()> {
    for root in [user, machine] {
        match root.open(RUN).and_then(|key| key.get_type(name)) {
            Ok(_) => return Ok(()),
            Err(error) if error.code() == ERROR_FILE_NOT_FOUND.to_hresult() => {}
            Err(error) => return Err(error),
        }
    }

    // NSIS can remove Run during upgrades. The plugin's enable() would also
    // overwrite StartupApproved, undoing a user's choice in Task Manager.
    let exe = std::env::current_exe()?;
    user.create(RUN)?
        .set_string(name, format!(r#""{}""#, exe.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_only_missing_entries_and_preserves_task_manager_choice() -> Result<()> {
        let transaction = windows_registry::Transaction::new()?;
        let root = CURRENT_USER
            .options()
            .transaction(&transaction)
            .read()
            .write()
            .create()
            .open(r"Software\ZmkBatteryCenterAutostartTest")?;
        let user = root.create("user")?;
        let machine = root.create("machine")?;
        let approved =
            user.create(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run")?;
        let disabled = [3, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0];
        approved.set_bytes("app", windows_registry::Type::Bytes, &disabled)?;

        restore("app", &user, &machine)?;
        let run = user.create(RUN)?;
        assert_eq!(
            run.get_string("app")?,
            format!(r#""{}""#, std::env::current_exe()?.display())
        );
        assert_eq!(approved.get_bytes("app")?, disabled);

        run.set_string("app", "existing command")?;
        restore("app", &user, &machine)?;
        assert_eq!(run.get_string("app")?, "existing command");

        run.remove_value("app")?;
        machine.create(RUN)?.set_string("app", "machine command")?;
        restore("app", &user, &machine)?;
        assert!(run.get_type("app").is_err());
        Ok(())
    }
}
