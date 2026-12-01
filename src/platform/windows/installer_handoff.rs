pub(super) mod directory;

use super::{
    installer_files::ProtectedInstallFile,
    installer_shell::{
        get_system_executable, launch_elevated, path_for_cmd_environment,
        trusted_install_environment, BATCH_SHORTCUT_COPY_FAILURE_EXIT_CODE, CMD_RELATIVE_PATH,
        WIN7_SHELL_EXECUTE_MAX_PARAMETER_CHARS,
    },
    validate_install_app_name, ResultType,
};
use hbb_common::{bail, log};
use std::{fs, io, path::Path};

const CHCP_RELATIVE_PATH: &str = "chcp.com";
const UTF8_CODE_PAGE: u32 = 65001;
const BATCH_CODE_PAGE_FAILURE_EXIT_CODE: u32 = 0x5253_0005;

pub(super) struct InstallCommands {
    pub script: String,
    pub files: Vec<ProtectedInstallFile>,
}

impl From<String> for InstallCommands {
    fn from(script: String) -> Self {
        Self {
            script,
            files: Vec::new(),
        }
    }
}

struct InstallCommandScript {
    file: ProtectedInstallFile,
    _files: Vec<ProtectedInstallFile>,
}

impl InstallCommandScript {
    fn release_files(&mut self) {
        self.file.release();
        for file in &mut self._files {
            file.release();
        }
    }
}

fn prepare_install_commands(cmds: &InstallCommands) -> ResultType<String> {
    let commands = cmds.script.replace("\r\n", "\n").replace('\n', "\r\n");
    let chcp_path = get_system_executable(CHCP_RELATIVE_PATH)?;
    let chcp = path_for_cmd_environment(&chcp_path)?;
    let files = cmds
        .files
        .iter()
        .map(|file| path_for_cmd_environment(file.path()).map(|path| format!("\"{path}\"")))
        .collect::<ResultType<Vec<_>>>()?
        .join(" ");
    // While the owner is alive, guards defer directory removal to Rust's Drop.
    // CMD removes them if uninstall has already terminated the owner.
    let directories = cmds
        .files
        .iter()
        .map(|file| {
            path_for_cmd_environment(file.directory())
                .map(|path| format!(" & rd \"{path}\" > nul 2>&1"))
        })
        .collect::<ResultType<Vec<_>>>()?
        .join("");
    // Call a fixed label so early EXIT /B still reaches cleanup, without reparsing a path.
    // Exit the dedicated cmd after self-deletion; EXIT /B would reopen the missing BAT.
    Ok(format!(
        "@echo off\r\nsetlocal EnableExtensions DisableDelayedExpansion\r\n\
         (type nul >\"%~f0.started\") 2>nul\r\n\
         set \"ERRORLEVEL=\"\r\n\
         call :rustdesk_install\r\n\
         set \"RUSTDESK_INSTALL_EXIT_CODE=%ERRORLEVEL%\"\r\n\
         rd /s /q \"%~f0.dir\" > nul 2>&1\r\n\
         (>\"%~f0.exit\" echo %RUSTDESK_INSTALL_EXIT_CODE%& del /q \"%~f0\" {files} > nul 2>&1{directories} & rd \"%~dp0\" > nul 2>&1 & exit %RUSTDESK_INSTALL_EXIT_CODE%)\r\n\
         :rustdesk_install\r\n\
         \"{chcp}\" {UTF8_CODE_PAGE} > nul || exit /b \
         {BATCH_CODE_PAGE_FAILURE_EXIT_CODE}\r\n\
         {}\r\n\
         set \"RUSTDESK_OUTPUT_DIR=%~f0.dir\"\r\n{commands}\r\nexit /b 0\r\n",
        trusted_install_environment()?
    ))
}

fn write_install_script(cmds: InstallCommands, path: &Path) -> ResultType<InstallCommandScript> {
    let commands = prepare_install_commands(&cmds)?;
    Ok(InstallCommandScript {
        file: ProtectedInstallFile::new(path, commands.as_bytes())?,
        _files: cmds.files,
    })
}

fn protected_install_parameters(script: &InstallCommandScript) -> ResultType<String> {
    let path = path_for_cmd_environment(script.file.path())?;
    let parameters = format!("/D /E:ON /V:OFF /C \"\"{path}\"\"");
    let length = parameters.encode_utf16().count();
    if length >= WIN7_SHELL_EXECUTE_MAX_PARAMETER_CHARS {
        bail!("Elevated command is too long: {length} UTF-16 characters");
    }
    Ok(parameters)
}

pub(super) fn run_cmds(cmds: impl Into<InstallCommands>, show: bool, tip: &str) -> ResultType<()> {
    validate_install_app_name(&crate::get_app_name())?;
    let path = directory::path()?.with_extension("bat");
    let mut script = write_install_script(cmds.into(), &path)?;
    let directory = script.file.path().with_extension("bat.dir");
    let cmd_path = get_system_executable(CMD_RELATIVE_PATH)?;
    let parameters = protected_install_parameters(&script)?;
    directory::create(&directory)?;
    // Close file DELETE handles before cmd opens the BAT or copies its inputs.
    // Waiting on a named pipe failed under F-Secure (#16840, #16842).
    // Directory guards protect paths only while their handles remain open.
    // They survive this release, but cannot protect against an attacker who can
    // control or terminate this process.
    // A cancelled UAC prompt can leave the protected inputs behind.
    script.release_files();
    // rkz: an installation is run by the Task Scheduler (rkz_task_commands); the elevated cmd only
    // starts the task and waits for it
    let (rkz_wrapper, parameters) = if tip == "install" {
        let bat = path_for_cmd_environment(script.file.path())?;
        // the task is made from this file so that it also starts on battery: a task made on the command
        // line starts only on mains power, and an installation on a laptop on battery never began
        let _ = fs::write(
            format!("{}.xml", script.file.path().display()),
            crate::rkz::task_xml(
                "cmd.exe",
                &format!("/D /C \"{}\"", script.file.path().display()),
                None,
            ),
        );
        let wrapper_path = directory::path()?.with_extension("bat");
        let mut wrapper =
            write_install_script(InstallCommands::from(rkz_task_commands(&bat)), &wrapper_path)?;
        wrapper.release_files();
        let wrapper_parameters = protected_install_parameters(&wrapper)?;
        (Some(wrapper), wrapper_parameters)
    } else {
        (None, parameters)
    };
    let process = launch_elevated(&cmd_path, &parameters, show).map_err(|err| {
        log::debug!("Failed to launch elevated installer: {err:#}");
        err.context(format!(
            "Installer handoff failed; protected directory may remain at {}",
            directory.display()
        ))
    })?;
    let exit_code = process.wait()?;
    // rkz: the exit codes the scripts leave (prepare_install_commands)
    let _ = fs::remove_file(format!("{}.exit", script.file.path().display()));
    let _ = fs::remove_file(format!("{}.started", script.file.path().display()));
    let _ = fs::remove_file(format!("{}.xml", script.file.path().display()));
    if let Some(wrapper) = &rkz_wrapper {
        let _ = fs::remove_file(format!("{}.exit", wrapper.file.path().display()));
        let _ = fs::remove_file(format!("{}.started", wrapper.file.path().display()));
    }
    if rkz_wrapper.is_some() && exit_code == 1460 {
        // the task still runs the install script: it must not be removed under it (it removes
        // itself at its end)
        std::mem::forget(script);
        bail!("Установка ещё идёт: задача не закончилась за 15 минут. Шаги записаны в C:\\Windows\\Temp\\rkz-install.log.");
    }
    // Cleanup must not change the result of an installation that already ran.
    match fs::symlink_metadata(&directory) {
        Ok(_) => log::warn!(
            "Protected installer directory may remain at {}",
            directory.display()
        ),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => log::warn!(
            "Protected installer directory may remain at {}: {err}",
            directory.display()
        ),
    }
    if exit_code != 0 {
        // rkz: in Russian, and where the steps are written
        let what = match tip {
            "install" => "Установка",
            "uninstall" => "Удаление",
            "update" => "Обновление",
            _ => tip,
        };
        let after = if tip == "install" {
            " Служба удалённого доступа поднимется сама в течение 10 минут или после перезагрузки."
        } else {
            ""
        };
        bail!(
            "{what} не завершилась (код {exit_code}): {}. Шаги записаны в C:\\Windows\\Temp\\rkz-install.log.{after}",
            elevated_install_failure_reason(exit_code)
        );
    }
    Ok(())
}

/// rkz: the elevated part of an installation. 29.11 Kaspersky took our program stopping the service
/// and writing the program into Program Files for an attack and removed what it wrote; the same done
/// by the Task Scheduler went through. So the install script `bat` is run by a one-time task as
/// SYSTEM; this script makes the task, runs it, waits up to 15 minutes for the exit code the install
/// script leaves in `<bat>.exit` and passes it on (1460: the task did not finish in time).
fn rkz_task_commands(bat: &str) -> String {
    format!(
        "schtasks /create /tn \"RKZ Desk install\" /xml \"{bat}.xml\" /f >nul 2>&1 || schtasks /create /tn \"RKZ Desk install\" /tr \"cmd.exe /D /C \\\"{bat}\\\"\" /sc once /st 23:59 /ru SYSTEM /rl HIGHEST /f >nul || exit /b 1\r\n\
del /q \"{bat}.exit\" \"{bat}.started\" \"{bat}.xml\" >nul 2>&1\r\n\
schtasks /run /tn \"RKZ Desk install\" >nul || exit /b 1\r\n\
for /l %%i in (1,1,60) do (\r\n\
if exist \"{bat}.started\" goto rkz_task_started\r\n\
ping -n 2 127.0.0.1 >nul\r\n\
)\r\n\
schtasks /delete /tn \"RKZ Desk install\" /f >nul 2>&1\r\n\
if not exist \"{bat}.started\" exit /b 1461\r\n\
:rkz_task_started\r\n\
del /q \"{bat}.started\" >nul 2>&1\r\n\
for /l %%i in (1,1,900) do (\r\n\
if exist \"{bat}.exit\" goto rkz_task_done\r\n\
ping -n 2 127.0.0.1 >nul\r\n\
)\r\n\
:rkz_task_done\r\n\
schtasks /delete /tn \"RKZ Desk install\" /f >nul 2>&1\r\n\
if not exist \"{bat}.exit\" exit /b 1460\r\n\
set /p RKZ_RC=<\"{bat}.exit\"\r\n\
del /q \"{bat}.exit\" >nul 2>&1\r\n\
exit /b %RKZ_RC%"
    )
}

fn elevated_install_failure_reason(exit_code: u32) -> &'static str {
    match exit_code {
        BATCH_CODE_PAGE_FAILURE_EXIT_CODE => "не удалось переключить кодовую страницу",
        BATCH_SHORTCUT_COPY_FAILURE_EXIT_CODE => "не удалось скопировать ярлык",
        1460 => "задача установки не закончилась за 15 минут",
        1461 => "Windows не смогла запустить задачу установки (так бывает, когда компьютер давно не перезагружали). \
                 Ничего не изменено: перезагрузите компьютер и запустите установку снова",
        _ => "одна из команд установки не выполнилась",
    }
}

#[cfg(test)]
mod tests {
    use super::super::installer_shell::shortcut_bytes;
    use super::*;
    use std::{os::windows::process::CommandExt, process::Stdio};

    #[test]
    fn protected_handoff_preserves_shortcuts_failures_and_cleanup() {
        const COMMAND_FAILURE: u32 = 77;
        for exit_code in [0, COMMAND_FAILURE] {
            let root =
                std::env::temp_dir().join(format!("rustdesk-handoff-{}", uuid::Uuid::new_v4()));
            let source = root.join("source 中文 !&^@().bat");
            fs::create_dir(&root).unwrap();
            let bytes = shortcut_bytes(r"C:\RustDesk.exe", Some("--tray"), None).unwrap();
            let shortcut =
                ProtectedInstallFile::new(&root.join("shortcut !&^@().tmp"), &bytes).unwrap();
            let marker = root.join("copied.lnk");
            let commands = InstallCommands {
                script: format!(
                    "copy /B /Y \"{}\" \"{}\" > nul\r\nexit /b {exit_code}",
                    shortcut.path().display(),
                    marker.display()
                ),
                files: vec![shortcut],
            };
            let mut script = write_install_script(commands, &source).unwrap();
            let runner = script.file.path().with_extension("bat.dir");
            fs::create_dir(&runner).unwrap();
            for file in std::iter::once(&mut script.file).chain(&mut script._files) {
                super::super::installer_files::tests::release_copy_fixture(file);
            }
            let output = run_script(&mut script);
            let copied = fs::read(&marker).unwrap();
            let cleaned = !runner.exists()
                && !script.file.path().exists()
                && script._files.iter().all(|file| !file.path().exists());
            drop(script);
            let directories_cleaned = fs::read_dir(&root).unwrap().count() == 1;
            fs::remove_dir_all(&root).unwrap();
            assert_eq!(
                output.status.code().map(|code| code as u32),
                Some(exit_code),
                "{output:?}"
            );
            assert_eq!(copied, bytes);
            assert!(
                cleaned && directories_cleaned,
                "The staged inputs must be removed"
            );
        }
    }

    // Mirrors run_cmds without UAC: the files are released before cmd starts and nothing
    // reaches cmd's stdin.
    fn run_script(script: &mut InstallCommandScript) -> std::process::Output {
        let parameters = protected_install_parameters(script).unwrap();
        script.release_files();
        std::process::Command::new(get_system_executable(CMD_RELATIVE_PATH).unwrap())
            .raw_arg(parameters)
            .creation_flags(::windows::Win32::System::Threading::CREATE_NO_WINDOW.0)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }
}
