//! rkz: what the company panel does through the service on this computer.
//!
//! The service goes to the panel on its own, once a minute, and every few seconds while a session
//! is open or a result waits to be reported. It names its ID and machine id and takes what was
//! assigned to it: a new permanent password, actions to run (reboot, a file for the desktop, a
//! program to install) and, when somebody connects with a password this computer does not know,
//! the one-time passes issued for it. Every few minutes it also tells the panel about this
//! computer (who is logged in, since when it runs, the room on the system disk, the network card),
//! which the administrator sees in the card of the computer. And it keeps the work time: every half
//! minute it notes what is going on at the computer (the person works, is away, the screen is
//! locked, nobody is logged in, an IT session is open) and reports the seconds per person and day.
//!
//! The panel is reached over plain HTTP, so everything that makes this computer do something comes
//! in a part of the answer signed with the update key, and the signature covers a random number
//! from the request: nobody on the network can answer instead of the panel or replay an old answer.

use crate::common::{encode64, post_request, RKZ_PANEL_URL, RKZ_RELEASE};
use hbb_common::{
    base64::{engine::general_purpose::STANDARD, Engine as _},
    config::Config,
    log, tokio, ResultType,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const CONTEXT: &[u8] = b"rkz panel v1\n";
const TICK: Duration = Duration::from_secs(5);
const IDLE: Duration = Duration::from_secs(60);
const SYS_EVERY: Duration = Duration::from_secs(10 * 60);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn nonce() -> String {
    hex::encode(hbb_common::rand::random::<[u8; 16]>())
}

fn me() -> (String, String) {
    (Config::get_id(), encode64(hbb_common::get_uuid()))
}

/// The signed part of an answer, or None when the signature does not fit this request.
fn open_signed(answer: &Value, nonce: &str) -> Option<Value> {
    let raw = STANDARD.decode(answer["signed"].as_str()?).ok()?;
    let mut msg = CONTEXT.to_vec();
    msg.extend_from_slice(nonce.as_bytes());
    msg.push(b'\n');
    msg.extend_from_slice(Config::get_id().as_bytes());
    msg.push(b'\n');
    msg.extend_from_slice(&raw);
    if !crate::update_metadata::rkz_verify_panel(&msg, answer["sig"].as_str()?) {
        log::warn!("rkz: panel answer with a wrong signature is ignored");
        return None;
    }
    serde_json::from_slice(&raw).ok()
}

async fn ask(path: &str, body: Value) -> ResultType<Value> {
    let text = post_request(format!("{}{}", RKZ_PANEL_URL, path), body.to_string(), "").await?;
    Ok(serde_json::from_str(&text)?)
}

#[tokio::main(flavor = "current_thread")]
async fn ask_sync(path: &str, body: Value) -> ResultType<Value> {
    ask(path, body).await
}

// ---------------------------------------------------------------- old shortcuts

/// The shortcut installations make now. Keep in step with APP in make_192.py and make_195.py.
const SHORTCUT: &str = "ОРКЗ Desk.lnk";

/// Shortcuts to this same program left by earlier installations. The July rollout renamed the
/// shortcut of the MSI package, and no installer knows that name, so none removes it; upstream and
/// our earlier builds named theirs differently.
const OLD_SHORTCUTS: [&str; 5] = [
    "Удалённый рабочий стол.lnk",
    "Удаленный рабочий стол.lnk",
    "RustDesk.lnk",
    "РКЗ Desk.lnk",
    "ОКРЗ Desk.lnk",
];

/// Whether a shortcut starts the installed program. A shortcut keeps its target as bytes in several
/// pieces, so the two parts are looked for separately; a copy of the program run from elsewhere (the
/// launchers for other servers people keep) is not under Program Files and does not match.
fn starts_program(path: &Path) -> bool {
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    let bytes = bytes.to_ascii_lowercase();
    let has = |part: &[u8]| bytes.windows(part.len()).any(|w| w == part);
    has(b"rustdesk.exe") && has(b"program files")
}

/// Removes the old shortcuts from the shared desktop and from every person's desktop, once the
/// current one is on the shared desktop: a person always keeps one way to start the program.
fn tidy_shortcuts() {
    let public = std::env::var("PUBLIC").unwrap_or_else(|_| "C:\\Users\\Public".to_owned());
    let public = PathBuf::from(public).join("Desktop");
    if !starts_program(&public.join(SHORTCUT)) {
        return;
    }
    let mut desktops = vec![public];
    let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_owned());
    if let Ok(list) = std::fs::read_dir(PathBuf::from(drive + "\\Users")) {
        desktops.extend(list.flatten().map(|e| e.path().join("Desktop")));
    }
    for dir in desktops {
        for name in OLD_SHORTCUTS {
            let path = dir.join(name);
            if starts_program(&path) {
                match std::fs::remove_file(&path) {
                    Ok(()) => log::info!("rkz: old shortcut removed: {}", path.display()),
                    Err(e) => log::warn!("rkz: old shortcut {} stays: {}", path.display(), e),
                }
            }
        }
    }
}

// ---------------------------------------------------------------- the service loop

pub fn start() {
    // after the installer has put the current shortcut in place
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(90));
        tidy_shortcuts();
    });
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(60));
        if crate::platform::is_installed() {
            if let Some(dir) = std::env::current_exe().ok().as_deref().and_then(Path::parent) {
                guard(dir);
            }
        }
    });
    std::thread::spawn(|| {
        let mut last = Instant::now();
        loop {
            std::thread::sleep(SAMPLE);
            // what passed since the last note, but no more than two notes: a computer that slept
            // does not count its sleep
            let secs = last.elapsed().as_secs().min(2 * SAMPLE.as_secs());
            last = Instant::now();
            work_note(secs);
        }
    });
    std::thread::spawn(|| {
        let mut last_post = Instant::now() - IDLE + Duration::from_secs(20);
        let mut last_seen = String::new();
        let mut results: Vec<Value> = Vec::new();
        let mut last_sys: Option<Instant> = None;
        let mut last_work = Instant::now();
        loop {
            std::thread::sleep(TICK);
            let conns = crate::server::rkz_conns();
            let busy = !conns.is_empty() || !crate::updater::has_no_active_conns();
            let seen = format!("{:?}", conns);
            // Often while somebody is connected (quick actions of the session come this way) or a
            // result waits; right away when a session starts or ends; otherwise once a minute.
            if !(busy || !results.is_empty() || seen != last_seen || last_post.elapsed() >= IDLE) {
                continue;
            }
            last_post = Instant::now();
            let sys = match last_sys {
                Some(t) if t.elapsed() < SYS_EVERY => None,
                _ => Some(sys_info()),
            };
            let with_sys = sys.is_some();
            // the work time goes once a minute, also while a session makes the visits frequent
            let work_due = last_work.elapsed() >= IDLE;
            let work = if work_due { work_unsent() } else { Vec::new() };
            match once(busy, &conns, &results, sys, &work) {
                Ok(todo) => {
                    last_seen = seen;
                    if with_sys {
                        last_sys = Some(Instant::now());
                    }
                    if work_due {
                        work_sent(&work);
                        last_work = Instant::now();
                    }
                    results.clear();
                    for a in todo {
                        if let Some(r) = run_action(&a) {
                            results.push(r);
                        }
                    }
                }
                Err(e) => log::debug!("rkz agent: {}", e),
            }
        }
    });
}

/// One visit to the panel. Returns the actions to run.
fn once(
    busy: bool,
    conns: &[(String, String)],
    results: &[Value],
    sys: Option<Value>,
    work: &[(WorkKey, WorkDay)],
) -> ResultType<Vec<Value>> {
    let have = Config::get_option("rkz-pw-rev");
    let n = nonce();
    let (id, uuid) = me();
    let answer = ask_sync(
        "api/agent",
        json!({
            "id": id,
            "uuid": uuid,
            "rev": have,
            "release": RKZ_RELEASE,
            "busy": busy,
            "nonce": n,
            "conns": conns.iter().map(|(id, name)| json!({"id": id, "name": name})).collect::<Vec<_>>(),
            "done": results,
            "sys": sys,
            "work": work.iter().map(|(k, d)| work_json(k, d)).collect::<Vec<_>>(),
        }),
    )?;
    let mut todo = Vec::new();
    if let Some(signed) = open_signed(&answer, &n) {
        if let Some(pw) = signed["password"].as_str() {
            let rev = signed["rev"].as_i64().unwrap_or(0).to_string();
            if !pw.is_empty() && rev != have && Config::set_permanent_password(pw) {
                Config::set_option("rkz-pw-rev".to_owned(), rev);
            }
        }
        if let Some(list) = signed["actions"].as_array() {
            todo = list.clone();
        }
    }
    // The panel hands a new release out computer by computer: "update" arrives when it is this
    // computer's turn. It needs no signature here, the update itself is checked against the key.
    if let Some(ver) = answer["update"].as_str() {
        if !ver.is_empty() && ver != RKZ_RELEASE && !busy {
            crate::updater::rkz_update_now();
        }
    }
    Ok(todo)
}

// ---------------------------------------------------------------- actions

fn run_action(a: &Value) -> Option<Value> {
    let id = a["id"].as_i64()?;
    // At most once: the number is remembered before the action starts, so an answer lost on the
    // way (a reboot) never makes this computer do the same thing twice.
    let last: i64 = Config::get_option("rkz-action-last").parse().unwrap_or(0);
    if id <= last {
        return None;
    }
    Config::set_option("rkz-action-last".to_owned(), id.to_string());
    let kind = a["kind"].as_str().unwrap_or("");
    log::info!("rkz: action {} {}", id, kind);
    let res = match kind {
        "reboot" => run(
            "shutdown",
            &[
                "/r",
                "/t",
                "60",
                "/c",
                "Компьютер будет перезагружен администратором через минуту. Сохраните работу.",
            ],
            Duration::from_secs(20),
        )
        .map(|_| "перезагрузка через минуту".to_owned()),
        "explorer" => restart_shell(),
        "spooler" => spooler_hard(),
        // the owner, 29.11: "поднимает панель задач, сбрасывает службу печати, прям жёстко, если та встала"
        "fixdesk" => {
            let shell = restart_shell();
            let print = spooler_hard();
            let text = format!(
                "{}; {}",
                shell.as_ref().unwrap_or_else(|e| e),
                print.as_ref().unwrap_or_else(|e| e)
            );
            if shell.is_ok() && print.is_ok() {
                Ok(text)
            } else {
                Err(text)
            }
        }
        "file" => file_action(&a["arg"], false),
        "install" => file_action(&a["arg"], true),
        "wake" => wake(&a["arg"]),
        // the owner, 30.11: a command run on a computer from the panel, its output back
        "cmd" => run_script(id, &a["arg"]),
        "wol" => wol_setup(),
        _ => Err("этот выпуск программы такого действия не знает".to_owned()),
    };
    Some(json!({"id": id, "ok": res.is_ok(), "out": res.unwrap_or_else(|e| e)}))
}

/// Runs a PowerShell script (passed encoded, so no quoting can break it) and returns its exit code,
/// whatever it is: the scripts below tell their outcome by it.
fn powershell(script: &str, limit: Duration) -> Result<i32, String> {
    let utf16: Vec<u8> = script.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let encoded = STANDARD.encode(utf16);
    let mut child = Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-EncodedCommand",
            &encoded,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("не запустилось: {}", e))?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status.code().unwrap_or(-1)),
            Ok(None) => {}
            Err(e) => return Err(e.to_string()),
        }
        if started.elapsed() > limit {
            let _ = child.kill();
            return Err("не завершилось вовремя и остановлено".to_owned());
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

/// The taskbar back. A frozen shell is stopped and Windows starts it again; when it does not come
/// back (or was not running at all), it is started as the person logged in, by a one-time task:
/// the service runs as the system and must not start the shell as itself.
/// The most output a command gives back: the panel keeps it with the action.
const SCRIPT_OUT_MAX: usize = 60_000;

/// `cmd` from the panel (only its main administrator can send it): a PowerShell or cmd script run as
/// SYSTEM, its exit code and output back. Not a long job: the visits to the panel wait for it.
fn run_script(id: i64, arg: &Value) -> Result<String, String> {
    let script = arg["script"].as_str().unwrap_or("");
    if script.trim().is_empty() {
        return Err("пустая команда".to_owned());
    }
    let limit = Duration::from_secs(arg["limit"].as_u64().unwrap_or(120).clamp(10, 600));
    let cmd_shell = arg["shell"].as_str() == Some("cmd");
    let (code, out) = script_file_run(&id.to_string(), cmd_shell, script, limit)?;
    let text = format!("код завершения {}\n{}", code, out);
    if code == 0 {
        Ok(text)
    } else {
        Err(text)
    }
}

/// Runs `script` from a file (not from the command line: any length and quoting work) and removes the
/// file. The output comes as UTF-8: cmd is switched to it, PowerShell writes it.
fn script_file_run(name: &str, cmd_shell: bool, script: &str, limit: Duration) -> Result<(i32, String), String> {
    let root = std::env::var("ProgramData").unwrap_or_else(|_| "C:\\ProgramData".to_owned());
    let dir = PathBuf::from(root).join("RustDesk").join("rkz-cmd");
    std::fs::create_dir_all(&dir).map_err(|e| format!("папка для команды: {}", e))?;
    let script = script.replace("\r\n", "\n").replace('\n', "\r\n");
    let path = dir.join(format!("{}.{}", name, if cmd_shell { "cmd" } else { "ps1" }));
    let body = if cmd_shell {
        format!("@echo off\r\nchcp 65001 >nul\r\n{}\r\n", script)
    } else {
        // the mark at the start makes Windows PowerShell 5.1 read the file as UTF-8
        format!(
            "\u{feff}[Console]::OutputEncoding = [Text.Encoding]::UTF8\r\n$ProgressPreference = 'SilentlyContinue'\r\n{}\r\n",
            script
        )
    };
    std::fs::write(&path, body).map_err(|e| format!("файл команды: {}", e))?;
    let mut command = if cmd_shell {
        let mut c = Command::new("cmd.exe");
        c.args(["/D", "/C"]).arg(&path);
        c
    } else {
        let mut c = Command::new("powershell.exe");
        c.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&path);
        c
    };
    let result = run_captured(&mut command, limit);
    let _ = std::fs::remove_file(&path);
    result
}

/// Runs `command` without a window; its output (then its errors) is kept up to SCRIPT_OUT_MAX bytes.
/// Stopped after `limit`. The output is read by threads into shared buffers: a process the command left
/// running can hold the pipes open, and the visits to the panel must not wait for it.
fn run_captured(command: &mut Command, limit: Duration) -> Result<(i32, String), String> {
    use std::sync::{Arc, Mutex};
    let mut child = command
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("не запустилось: {}", e))?;
    fn drain<R: Read + Send + 'static>(
        pipe: Option<R>,
        kept: Arc<Mutex<Vec<u8>>>,
    ) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let Some(mut pipe) = pipe else { return };
            let mut buf = [0u8; 8192];
            // read to the end even past the limit: a full pipe would stop the command
            while let Ok(n) = pipe.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if let Ok(mut k) = kept.lock() {
                    let room = SCRIPT_OUT_MAX.saturating_sub(k.len());
                    k.extend_from_slice(&buf[..n.min(room)]);
                }
            }
        })
    }
    let out = Arc::new(Mutex::new(Vec::new()));
    let err = Arc::new(Mutex::new(Vec::new()));
    let readers = [
        drain(child.stdout.take(), out.clone()),
        drain(child.stderr.take(), err.clone()),
    ];
    let started = Instant::now();
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status.code().unwrap_or(-1)),
            Ok(None) => {}
            Err(e) => return Err(e.to_string()),
        }
        if started.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    let wait_readers = Instant::now();
    while readers.iter().any(|r| !r.is_finished()) && wait_readers.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let mut text = String::from_utf8_lossy(&out.lock().map(|k| k.clone()).unwrap_or_default()).into_owned();
    let errors = String::from_utf8_lossy(&err.lock().map(|k| k.clone()).unwrap_or_default()).into_owned();
    if !errors.trim().is_empty() {
        text.push_str("\n--- ошибки ---\n");
        text.push_str(&errors);
    }
    if text.len() > SCRIPT_OUT_MAX {
        let mut cut = SCRIPT_OUT_MAX;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
    }
    match code {
        Some(c) => Ok((c, text)),
        None => Err(format!("не завершилось за {} с и остановлено\n{}", limit.as_secs(), text)),
    }
}

/// `wol` from the panel: every network card may wake the computer by the magic packet, and Windows fast
/// startup is off (it shuts down into a hibernation in which many cards do not listen). The owner, 30.11:
/// of 32 computers woken from the server 6 came. The cards are not restarted (one that does not come
/// back leaves the computer without the network): the settings work after the next restart. The BIOS
/// has to allow it too, that is not reachable from here.
const WOL_SCRIPT: &str = r##"
$want = @{ '*WakeOnMagicPacket' = '1'; 'S5WakeOnLan' = '1'; 'EnablePME' = '1'; '*DeviceSleepOnDisconnect' = '0'; '*ModernStandbyWoLMagicPacket' = '1' }
$report = @()
$cards = @(Get-NetAdapter -Physical -ErrorAction SilentlyContinue | Where-Object { $_.Status -ne 'Disabled' })
if (-not $cards) { $report += 'сетевых карт не найдено' }
$wakeable = @(powercfg /devicequery wake_programmable)
foreach ($n in $cards) {
  $done = @()
  try { Set-NetAdapterPowerManagement -Name $n.Name -WakeOnMagicPacket Enabled -NoRestart -ErrorAction Stop; $done += 'пакет включения' } catch { }
  foreach ($p in @(Get-NetAdapterAdvancedProperty -Name $n.Name -AllProperties -ErrorAction SilentlyContinue)) {
    $v = $want[$p.RegistryKeyword]
    if ($null -eq $v -or ($p.RegistryValue -join '') -eq $v) { continue }
    if ($p.ValidRegistryValues -and ($p.ValidRegistryValues -notcontains $v)) { continue }
    try { Set-NetAdapterAdvancedProperty -Name $n.Name -RegistryKeyword $p.RegistryKeyword -RegistryValue $v -NoRestart -ErrorAction Stop; $done += $p.DisplayName } catch { }
  }
  if ($wakeable -contains $n.InterfaceDescription) { powercfg /deviceenablewake $n.InterfaceDescription | Out-Null; $done += 'разрешено будить компьютер' }
  $what = if ($done) { $done -join ', ' } else { 'менять нечего или карта этого не умеет' }
  $report += ('{0} ({1}, {2}): {3}' -f $n.Name, $n.InterfaceDescription, $n.MacAddress, $what)
}
$pw = 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Power'
if ((Get-ItemProperty $pw -ErrorAction SilentlyContinue).HiberbootEnabled -ne 0) {
  Set-ItemProperty $pw -Name HiberbootEnabled -Value 0 -Type DWord
  $report += 'быстрый запуск Windows выключен'
} else { $report += 'быстрый запуск Windows уже был выключен' }
$report += 'Заработает после перезагрузки компьютера. Если и после неё он не просыпается, пробуждение выключено в BIOS.'
$report -join "`n"
"##;

fn wol_setup() -> Result<String, String> {
    match script_file_run("wol", false, WOL_SCRIPT, Duration::from_secs(120))? {
        (0, out) => Ok(out.trim().to_owned()),
        (code, out) => Err(format!("код завершения {}\n{}", code, out.trim())),
    }
}

fn restart_shell() -> Result<String, String> {
    let code = powershell(
        r#"
$ErrorActionPreference = 'SilentlyContinue'
$was = [bool](Get-Process explorer)
Get-Process explorer | Stop-Process -Force
for ($i = 0; $i -lt 12; $i++) { Start-Sleep -Milliseconds 700; if (Get-Process explorer) { if ($was) { exit 0 } else { exit 1 } } }
$user = (Get-CimInstance Win32_ComputerSystem).UserName
if (-not $user) { exit 4 }
schtasks /create /tn rkz-shell /tr explorer.exe /sc once /st 23:59 /ru "$user" /it /f | Out-Null
schtasks /run /tn rkz-shell | Out-Null
Start-Sleep -Seconds 4
schtasks /delete /tn rkz-shell /f | Out-Null
if (Get-Process explorer) { exit 2 } else { exit 3 }
"#,
        Duration::from_secs(45),
    )?;
    match code {
        0 => Ok("панель задач перезапущена".to_owned()),
        1 | 2 => Ok("панели задач не было, запущена заново".to_owned()),
        4 => Err("панель задач: в Windows никто не вошёл".to_owned()),
        _ => Err("панель задач не поднялась".to_owned()),
    }
}

/// Printing back, the hard way when needed: the print service is stopped; when it hangs, its
/// process is killed; the queue is emptied (jobs waiting to print are dropped) and the service
/// started again.
fn spooler_hard() -> Result<String, String> {
    let code = powershell(
        r#"
$ErrorActionPreference = 'SilentlyContinue'
Stop-Service Spooler -Force -NoWait
$until = (Get-Date).AddSeconds(15)
while ((Get-Service Spooler).Status -ne 'Stopped' -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 500 }
$hard = $false
if ((Get-Service Spooler).Status -ne 'Stopped') { taskkill /F /IM spoolsv.exe | Out-Null; $hard = $true; Start-Sleep -Seconds 2 }
Get-Process PrintIsolationHost | Stop-Process -Force
Remove-Item "$env:SystemRoot\System32\spool\PRINTERS\*" -Force -Recurse
Start-Service Spooler
Start-Sleep -Seconds 2
if ((Get-Service Spooler).Status -eq 'Running') { if ($hard) { exit 10 } else { exit 0 } } else { exit 4 }
"#,
        Duration::from_secs(60),
    )?;
    match code {
        0 => Ok("служба печати перезапущена, очередь очищена".to_owned()),
        10 => Ok("служба печати висела: остановлена принудительно, очередь очищена, запущена".to_owned()),
        _ => Err("служба печати не запустилась".to_owned()),
    }
}

/// Sends the switch-on signal for a computer in the same network as this one. The panel asks a
/// neighbour to do it: its own signal does not pass the router into other networks.
fn wake(arg: &Value) -> Result<String, String> {
    let macs: Vec<wol::MacAddr> = arg["macs"]
        .as_array()
        .map(|list| list.iter().filter_map(|m| m.as_str()?.parse().ok()).collect())
        .unwrap_or_default();
    if macs.is_empty() {
        return Err("неверный адрес сетевой карты".to_owned());
    }
    let bcast: Option<std::net::IpAddr> = arg["bcast"].as_str().and_then(|s| s.parse().ok());
    let mut sent = 0;
    for mac in &macs {
        // through every network card of this computer: which one faces that computer is not known
        for iface in default_net::get_interfaces() {
            for v4 in iface.ipv4.iter().filter(|x| !x.addr.is_loopback()) {
                if wol::send_wol(*mac, None, Some(std::net::IpAddr::V4(v4.addr))).is_ok() {
                    sent += 1;
                }
            }
        }
        if let Some(b) = bcast {
            if wol::send_wol(*mac, Some(b), None).is_ok() {
                sent += 1;
            }
        }
    }
    if sent == 0 {
        Err("сигнал не отправился: у компьютера нет сети".to_owned())
    } else {
        Ok("сигнал включения отправлен".to_owned())
    }
}

// ---------------------------------------------------------------- about this computer

/// What the card of this computer in the program shows: who is logged in to Windows, how long it
/// runs, the room on the system disk, and the network card, by which it can be switched on.
fn sys_info() -> Value {
    let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_owned());
    let root: Vec<u16> = format!("{}\\", drive).encode_utf16().chain(Some(0)).collect();
    let (mut free, mut total) = (0u64, 0u64);
    unsafe {
        let _ = windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            windows::core::PCWSTR(root.as_ptr()),
            Some(&mut free as *mut u64),
            Some(&mut total as *mut u64),
            None,
        );
    }
    let up = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() } / 1000;
    json!({
        "user": crate::platform::get_active_username(),
        "up": up,
        "disk": drive,
        "free": free,
        "total": total,
        "mac": panel_mac(),
        "upd": log_tail("rkz-update.log", 900),
        "guard": log_tail("rkz-guard.log", 500),
    })
}

/// The network card through which this computer reaches the panel.
fn panel_mac() -> String {
    let host = RKZ_PANEL_URL
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or("");
    let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") else {
        return String::new();
    };
    // nothing is sent: connecting a UDP socket only picks the route
    if sock.connect(host).is_err() {
        return String::new();
    }
    let Ok(local) = sock.local_addr() else {
        return String::new();
    };
    for iface in default_net::get_interfaces() {
        if iface.ipv4.iter().any(|x| std::net::IpAddr::V4(x.addr) == local.ip()) {
            if let Some(mac) = iface.mac_addr {
                return mac.address();
            }
        }
    }
    String::new()
}

fn run(program: &str, args: &[&str], limit: Duration) -> Result<i32, String> {
    let mut child = Command::new(program)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("не запустилось: {}", e))?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let code = status.code().unwrap_or(-1);
                // 3010: an installer finished and asks for a reboot
                return if status.success() || code == 3010 {
                    Ok(code)
                } else {
                    Err(format!("завершилось с кодом {}", code))
                };
            }
            Ok(None) => {}
            Err(e) => return Err(e.to_string()),
        }
        if started.elapsed() > limit {
            let _ = child.kill();
            return Err("не завершилось вовремя и остановлено".to_owned());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn file_action(arg: &Value, install: bool) -> Result<String, String> {
    let name = arg["name"].as_str().unwrap_or("");
    let fid = arg["fid"].as_str().unwrap_or("");
    let sha = arg["sha256"].as_str().unwrap_or("");
    let size = arg["size"].as_u64().unwrap_or(0);
    // the name becomes a file name here, nothing in it may lead out of the folder
    if name.is_empty()
        || name.contains(|c: char| "\\/:*?\"<>|".contains(c) || c.is_control())
        || name.starts_with('.')
        || fid.is_empty()
        || !fid.chars().all(|c| c.is_ascii_hexdigit())
        || size == 0
    {
        return Err("неверное описание файла".to_owned());
    }
    if !install {
        let desktop = PathBuf::from(std::env::var("PUBLIC").unwrap_or_else(|_| "C:\\Users\\Public".to_owned()))
            .join("Desktop");
        download(fid, &desktop.join(name), size, sha)?;
        return Ok("файл на рабочем столе".to_owned());
    }
    let dir = PathBuf::from(std::env::var("ProgramData").unwrap_or_else(|_| "C:\\ProgramData".to_owned()))
        .join("RustDesk")
        .join("rkz-files")
        .join(fid);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(name);
    let res = download(fid, &path, size, sha).and_then(|_| {
        let extra: Vec<&str> = arg["args"].as_str().unwrap_or("").split_whitespace().collect();
        let limit = Duration::from_secs(20 * 60);
        let p = path.to_string_lossy().to_string();
        let code = if name.to_lowercase().ends_with(".msi") {
            let mut all = vec!["/i", p.as_str(), "/qn", "/norestart"];
            all.extend(extra);
            run("msiexec", &all, limit)?
        } else {
            run(&p, &extra, limit)?
        };
        Ok(if code == 3010 {
            "установлено, нужна перезагрузка".to_owned()
        } else {
            "установлено".to_owned()
        })
    });
    let _ = std::fs::remove_dir_all(&dir);
    res
}

/// Takes the file from the panel and keeps it only when size and checksum are the ones named in
/// the signed action.
fn download(fid: &str, to: &Path, size: u64, sha: &str) -> Result<(), String> {
    let url = format!("{}api/agent/file", RKZ_PANEL_URL);
    let (id, uuid) = me();
    let resp = crate::hbbs_http::create_http_client_with_url(&url)
        .post(&url)
        .header("Content-Type", "application/json")
        .body(json!({"id": id, "uuid": uuid, "fid": fid}).to_string())
        .send()
        .map_err(|e| format!("файл не получен: {}", e))?;
    if !resp.status().is_success() {
        return Err(format!("файл не получен: сервер ответил {}", resp.status().as_u16()));
    }
    let mut resp = resp.take(size.saturating_add(1));
    let part = to.with_extension("rkzpart");
    let res = (|| -> Result<(), String> {
        let mut f = std::fs::File::create(&part).map_err(|e| e.to_string())?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 256 * 1024];
        let mut total = 0u64;
        loop {
            let n = resp.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            f.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            total += n as u64;
        }
        if total != size || !hex::encode(hasher.finalize()).eq_ignore_ascii_case(sha) {
            return Err("файл повреждён при передаче".to_owned());
        }
        Ok(())
    })();
    match res {
        Ok(()) => std::fs::rename(&part, to).map_err(|e| e.to_string()),
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            Err(e)
        }
    }
}

// ---------------------------------------------------------------- work time

/// A person counts as working while the mouse or keyboard was touched within this time: reading a
/// page or a short call does not drop out, a computer left alone stops counting after it.
const IDLE_AFTER_MS: u32 = 5 * 60 * 1000;
const SAMPLE: Duration = Duration::from_secs(30);

/// The day by this computer's clock ("2026-11-29") and the Windows account; empty: nobody logged in.
type WorkKey = (String, String);

/// Seconds per state, in the order of WORK_STATES: works, at the computer without touching it,
/// screen locked, nobody logged in, an IT session open. And the first and the last minute worked.
#[derive(Clone, Default)]
struct WorkDay {
    secs: [u64; 5],
    first: String,
    last: String,
}
const WORK_STATES: [&str; 5] = ["a", "i", "l", "n", "r"];

lazy_static::lazy_static! {
    static ref WORK: std::sync::Mutex<std::collections::HashMap<WorkKey, WorkDay>> =
        std::sync::Mutex::new(work_load());
}

/// What the panel has not taken yet lives in a file: a restart or a day without the network loses
/// nothing.
fn work_file() -> PathBuf {
    PathBuf::from(std::env::var("ProgramData").unwrap_or_else(|_| "C:\\ProgramData".to_owned()))
        .join("RustDesk")
        .join("rkz-work.json")
}

fn work_json(k: &WorkKey, d: &WorkDay) -> Value {
    let mut v = json!({"d": k.0, "u": k.1, "f": d.first, "t": d.last});
    for (i, name) in WORK_STATES.iter().enumerate() {
        v[*name] = json!(d.secs[i]);
    }
    v
}

fn work_load() -> std::collections::HashMap<WorkKey, WorkDay> {
    let mut out = std::collections::HashMap::new();
    let Ok(text) = std::fs::read_to_string(work_file()) else {
        return out;
    };
    let Ok(Value::Array(list)) = serde_json::from_str::<Value>(&text) else {
        return out;
    };
    for v in list {
        let (Some(day), Some(user)) = (v["d"].as_str(), v["u"].as_str()) else {
            continue;
        };
        let mut d = WorkDay {
            first: v["f"].as_str().unwrap_or("").to_owned(),
            last: v["t"].as_str().unwrap_or("").to_owned(),
            ..Default::default()
        };
        for (i, name) in WORK_STATES.iter().enumerate() {
            d.secs[i] = v[*name].as_u64().unwrap_or(0);
        }
        out.insert((day.to_owned(), user.to_owned()), d);
    }
    out
}

fn work_save(w: &std::collections::HashMap<WorkKey, WorkDay>) {
    let path = work_file();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let list: Vec<Value> = w.iter().map(|(k, d)| work_json(k, d)).collect();
    let part = path.with_extension("part");
    if std::fs::write(&part, Value::Array(list).to_string()).is_ok() {
        let _ = std::fs::rename(&part, &path);
    }
}

/// Milliseconds since the mouse or keyboard of this session was last touched. None when Windows
/// does not tell; then the time is not counted as work.
fn idle_ms() -> Option<u32> {
    use winapi::um::winuser::{GetLastInputInfo, LASTINPUTINFO};
    let mut lii = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    if unsafe { GetLastInputInfo(&mut lii) } == 0 {
        return None;
    }
    Some(unsafe { windows::Win32::System::SystemInformation::GetTickCount() }.wrapping_sub(lii.dwTime))
}

/// Notes what went on at this computer during the last `secs` seconds.
fn work_note(secs: u64) {
    if secs == 0 {
        return;
    }
    // an IT session counts by itself: its mouse and keyboard are not the person's work
    let state = if !crate::server::rkz_conns().is_empty() {
        4
    } else if crate::platform::is_prelogin() {
        3
    } else if crate::platform::is_locked() {
        2
    } else {
        match idle_ms() {
            Some(ms) if ms < IDLE_AFTER_MS => 0,
            _ => 1,
        }
    };
    let user = if state == 3 {
        String::new()
    } else {
        crate::platform::get_active_username()
    };
    let now = chrono::Local::now();
    let hm = now.format("%H:%M").to_string();
    let mut w = WORK.lock().unwrap();
    let d = w.entry((now.format("%Y-%m-%d").to_string(), user)).or_default();
    d.secs[state] += secs;
    if state == 0 {
        if d.first.is_empty() {
            d.first = hm.clone();
        }
        d.last = hm;
    }
    work_save(&w);
}

fn work_unsent() -> Vec<(WorkKey, WorkDay)> {
    WORK.lock()
        .unwrap()
        .iter()
        .map(|(k, d)| (k.clone(), d.clone()))
        .collect()
}

/// The panel took these. They are subtracted rather than cleared: what was noted while the answer
/// was on its way stays for the next visit.
fn work_sent(sent: &[(WorkKey, WorkDay)]) {
    let mut w = WORK.lock().unwrap();
    for (k, d) in sent {
        if let Some(cur) = w.get_mut(k) {
            for i in 0..WORK_STATES.len() {
                cur.secs[i] = cur.secs[i].saturating_sub(d.secs[i]);
            }
            if cur.secs.iter().all(|s| *s == 0) {
                w.remove(k);
            }
        }
    }
    work_save(&w);
}

// ---------------------------------------------------------------- the service watchdog

/// `--rkz-check`, run every 10 minutes by a task of the system that the installer makes: the
/// service that gives remote access exists and runs. A computer nobody can reach costs a trip to
/// it; an installation cut short (29.11 on the computer of Uzun the old service went and the new
/// one did not come) or a service that died is put right here.
pub fn service_check() {
    // a service stopped on purpose stays stopped
    if Config::get_option("stop-service") == "Y" {
        return;
    }
    let sc = |args: &[&str]| {
        Command::new("sc")
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
    };
    let Ok(query) = sc(&["query", "RustDesk"]) else {
        return;
    };
    if String::from_utf8_lossy(&query.stdout).contains("RUNNING") {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    // 1060: there is no such service
    if query.status.code() == Some(1060) {
        let made = sc(&[
            "create",
            "RustDesk",
            "binpath=",
            &format!("\"{}\" --service", exe.display()),
            "start=",
            "auto",
            "DisplayName=",
            "RustDesk Service",
        ]);
        log::warn!("rkz: the service was missing, created: {:?}", made.map(|o| o.status.code()));
    }
    let started = sc(&["start", "RustDesk"]);
    log::warn!("rkz: the service was not running, started: {:?}", started.map(|o| o.status.code()));
}

/// The guard of remote access, a script of the system run by the task «RKZ Desk check» every 5
/// minutes as SYSTEM; this program runs nothing of it, everything is done by programs of Windows.
/// 29.11 Kaspersky took the new program, unpacked a moment ago and running as SYSTEM, stopping the
/// service and overwriting the program in Program Files for an attack: it stopped it and removed every
/// program file it had written, the computers were left without the program. The same swap done by
/// the Task Scheduler, cmd and robocopy went through (checked on the meeting room computer). So:
/// - an update (`rkz-update.txt` names the folder of the new files, left by update_by_guard) is swapped
///   here: the running program is kept in `rkz-prev`, the service stopped, the files copied, started;
/// - a running service without a kept copy gets one (the first run after this version came);
/// - a service not running for a minute is started (an update cut short, a service that died);
/// - a service that does not run 30 seconds after its start gets back the kept program.
const GUARD: &str = "@echo off\r\n\
chcp 65001 >nul\r\n\
rem ORKZ Desk: the remote access service must run. Made by the program, run by the task RKZ Desk check.\r\n\
set \"LOG=%SystemRoot%\\Temp\\rkz-guard.log\"\r\n\
set \"HERE=%~dp0\"\r\n\
if exist \"%HERE%rkz-update.txt\" goto update\r\n\
sc query RustDesk | find \"RUNNING\" >nul && goto keep\r\n\
ping -n 61 127.0.0.1 >nul\r\n\
sc query RustDesk | find \"RUNNING\" >nul && exit /b 0\r\n\
echo %date% %time% the service is not running >>\"%LOG%\"\r\n\
sc query RustDesk >nul 2>&1 || sc create RustDesk binpath= \"\\\"%HERE%RustDesk.exe\\\" --service\" start= auto DisplayName= \"RustDesk Service\" >>\"%LOG%\" 2>&1\r\n\
sc start RustDesk >>\"%LOG%\" 2>&1\r\n\
goto check\r\n\
:keep\r\n\
if exist \"%HERE%rkz-prev\\librustdesk.dll\" exit /b 0\r\n\
echo %date% %time% keeping a copy of the program >>\"%LOG%\"\r\n\
robocopy \"%HERE%.\" \"%HERE%rkz-prev\" /E /XD \"%HERE%rkz-prev\" /XF rkz-guard.cmd rkz-update.txt /R:1 /W:1 /NP /NJH /NJS /NFL /NDL >>\"%LOG%\" 2>&1\r\n\
exit /b 0\r\n\
:update\r\n\
set /p SRC=<\"%HERE%rkz-update.txt\"\r\n\
del /f /q \"%HERE%rkz-update.txt\"\r\n\
if not exist \"%SRC%\\librustdesk.dll\" (echo %date% %time% no update files in %SRC% >>\"%LOG%\" & exit /b 1)\r\n\
echo %date% %time% update from %SRC% >>\"%LOG%\"\r\n\
sc query RustDesk | find \"RUNNING\" >nul && robocopy \"%HERE%.\" \"%HERE%rkz-prev\" /MIR /XD \"%HERE%rkz-prev\" /XF rkz-guard.cmd rkz-update.txt /R:1 /W:1 /NP /NJH /NJS /NFL /NDL >>\"%LOG%\" 2>&1\r\n\
sc stop RustDesk >>\"%LOG%\" 2>&1\r\n\
for /l %%i in (1,1,20) do (sc query RustDesk | find \"STOPPED\" >nul && goto stopped & ping -n 2 127.0.0.1 >nul)\r\n\
:stopped\r\n\
taskkill /F /IM RustDesk.exe >>\"%LOG%\" 2>&1\r\n\
robocopy \"%SRC%\" \"%HERE%.\" /E /R:3 /W:1 /NP /NJH /NJS /NFL /NDL >>\"%LOG%\" 2>&1\r\n\
if errorlevel 8 (echo %date% %time% the files were not copied >>\"%LOG%\" & goto back)\r\n\
echo %date% %time% files copied >>\"%LOG%\"\r\n\
sc start RustDesk >>\"%LOG%\" 2>&1\r\n\
:check\r\n\
ping -n 31 127.0.0.1 >nul\r\n\
sc query RustDesk | find \"RUNNING\" >nul && (echo %date% %time% running >>\"%LOG%\" & exit /b 0)\r\n\
:back\r\n\
if not exist \"%HERE%rkz-prev\\librustdesk.dll\" (echo %date% %time% no previous program to put back >>\"%LOG%\" & exit /b 1)\r\n\
echo %date% %time% putting back the program from before the update >>\"%LOG%\"\r\n\
taskkill /F /IM RustDesk.exe >>\"%LOG%\" 2>&1\r\n\
robocopy \"%HERE%rkz-prev\" \"%HERE%.\" /E /R:3 /W:1 /NP /NJH /NJS /NFL /NDL >>\"%LOG%\" 2>&1\r\n\
sc start RustDesk >>\"%LOG%\" 2>&1\r\n\
ping -n 31 127.0.0.1 >nul\r\n\
sc query RustDesk >>\"%LOG%\" 2>&1\r\n";

/// Puts the guard next to the program in `dir` and (re)makes its task. The service does it at its
/// start and an update before it leaves the swap to the guard (the task of the installer started
/// this program, the service replaces it with the guard).
pub fn guard(dir: &Path) {
    let script = dir.join("rkz-guard.cmd");
    if std::fs::read(&script).ok().as_deref() != Some(GUARD.as_bytes()) {
        if let Err(e) = std::fs::write(&script, GUARD) {
            log::warn!("rkz: the guard is not written to {}: {}", script.display(), e);
            return;
        }
    }
    let made = Command::new("schtasks")
        .args([
            "/create",
            "/tn",
            "RKZ Desk check",
            "/tr",
            &format!("cmd.exe /c \"{}\"", script.display()),
            "/sc",
            "minute",
            "/mo",
            "5",
            "/ru",
            "SYSTEM",
            "/rl",
            "HIGHEST",
            "/f",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    log::info!("rkz: the guard task: {:?}", made.map(|o| o.status.code()));
}

/// `--update` of the new program, unpacked by its package next to this file: it leaves the swap to the
/// guard (see GUARD) and does nothing an antivirus could take for an attack, it only writes where the
/// new files are and wakes the guard.
pub fn update_by_guard() -> ResultType<()> {
    let (_, path, _, _) = crate::platform::get_install_info();
    let dir = PathBuf::from(&path);
    let exe = std::env::current_exe()?;
    let Some(src) = exe.parent() else {
        hbb_common::bail!("the new program has no folder: {}", exe.display());
    };
    guard(&dir);
    if !dir.join("rkz-guard.cmd").exists() {
        hbb_common::bail!("the guard is not in {}", dir.display());
    }
    std::fs::write(dir.join("rkz-update.txt"), format!("{}\r\n", src.display()))?;
    let run = Command::new("schtasks")
        .args(["/run", "/tn", "RKZ Desk check"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    log::info!("rkz: the update from {} is left to the guard: {:?}", src.display(), run.map(|o| o.status.code()));
    Ok(())
}

/// The end of a log of the system for the card of this computer: what the last update and the guard
/// did reaches the panel without a trip to the computer.
fn log_tail(name: &str, max: usize) -> String {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_owned());
    let Ok(data) = std::fs::read(PathBuf::from(root).join("Temp").join(name)) else {
        return String::new();
    };
    let tail = &data[data.len().saturating_sub(max)..];
    String::from_utf8_lossy(tail).replace('\r', "")
}

// ---------------------------------------------------------------- how sessions end

/// Tells the panel how a connection from this program ended (the owner, 29.11: to tell real
/// drops from sessions closed on purpose). `end`: the last error the session showed, as
/// (message type, text, whether the program retries it); None when nobody saw an error, that is,
/// the administrator closed it. A retried error is a drop of the connection.
pub fn session_end(peer: String, end: Option<(String, String, bool)>, transport: String, secs: u64) {
    std::thread::spawn(move || {
        let (kind, text) = match &end {
            None => ("closed", String::new()),
            Some((t, text, _)) if t == "restarting" => ("restart", text.clone()),
            Some((_, text, true)) => ("drop", text.clone()),
            Some((_, text, false)) if text.to_lowercase().contains("offline") => ("offline", text.clone()),
            Some((_, text, false)) => ("error", text.clone()),
        };
        let body = json!({
            "peer": peer.clone(),
            "kind": kind,
            "text": text.chars().take(300).collect::<String>(),
            "transport": transport,
            "secs": secs,
        });
        // under the administrator's account, or, without one, as this computer
        let token = hbb_common::config::LocalConfig::get_option("access_token");
        let res = if !token.is_empty() {
            let url = format!("{}api/client/session_end", RKZ_PANEL_URL);
            crate::hbbs_http::create_http_client_with_url(&url)
                .post(&url)
                .header("Authorization", format!("Bearer {}", token))
                .header("Content-Type", "application/json")
                .timeout(Duration::from_secs(8))
                .body(body.to_string())
                .send()
                .map(|r| r.status().as_u16())
                .map_err(|e| e.to_string())
        } else {
            let (id, uuid) = me();
            let mut body = body;
            body["id"] = json!(id);
            body["uuid"] = json!(uuid);
            ask_sync("api/machine/session_end", body)
                .map(|_| 200)
                .map_err(|e| e.to_string())
        };
        log::info!("rkz: session with {} ended ({}), reported: {:?}", peer, kind, res);
    });
}

// ---------------------------------------------------------------- help requests for administrators

/// An administrator logged in to the program under a panel account is told when somebody presses
/// «Нужна помощь»: a Windows notification, and a click on it connects to that computer (the owner,
/// 29.11). It runs in the tray process, so it works while the main window is closed. Requests open
/// when it starts are not announced, only those that come later.
pub fn help_watch() {
    std::thread::spawn(|| {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            );
        }
        let mut seen: Option<i64> = None;
        loop {
            std::thread::sleep(Duration::from_secs(15));
            // read from the file: the login happens in the main window, which is another process
            let token = hbb_common::config::LocalConfig::get_option_from_file("access_token");
            if token.is_empty() {
                seen = None;
                continue;
            }
            let list = match help_list(&token) {
                Ok(list) => list,
                Err(e) => {
                    log::debug!("rkz: help requests not read: {}", e);
                    continue;
                }
            };
            let top = list.iter().filter_map(|r| r["id"].as_i64()).max().unwrap_or(0);
            if let Some(seen) = seen {
                for r in list.iter().filter(|r| r["id"].as_i64().unwrap_or(0) > seen) {
                    help_toast(r);
                }
            }
            seen = Some(seen.unwrap_or(0).max(top));
        }
    });
}

fn help_list(token: &str) -> ResultType<Vec<Value>> {
    let url = format!("{}api/client/help", RKZ_PANEL_URL);
    let resp = crate::hbbs_http::create_http_client_with_url(&url)
        .get(&url)
        .header("Authorization", format!("Bearer {}", token))
        .timeout(Duration::from_secs(8))
        .send()?;
    if !resp.status().is_success() {
        hbb_common::bail!("the panel answered {}", resp.status().as_u16());
    }
    let v: Value = serde_json::from_str(&resp.text()?)?;
    Ok(v.as_array().cloned().unwrap_or_default())
}

fn xml_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The notification of one request. Clicking it opens the same link as «Подключиться» in the
/// panel, so the program connects to that computer whether its window is open or not.
fn help_toast(r: &Value) {
    use chrono::TimeZone;
    let peer = r["peer"].as_str().unwrap_or("");
    if peer.is_empty() || !peer.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return;
    }
    let name = xml_text(r["name"].as_str().unwrap_or(peer));
    let host = xml_text(r["host"].as_str().unwrap_or(""));
    let when = chrono::Local
        .timestamp_opt(r["created"].as_i64().unwrap_or(0), 0)
        .single()
        .map(|t| t.format("%H:%M").to_string())
        .unwrap_or_default();
    let line = [host.as_str(), when.as_str()]
        .iter()
        .filter(|s| !s.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    let xml = format!(
        "<toast activationType=\"protocol\" launch=\"rustdesk://connection/new/{peer}\" scenario=\"reminder\">\
         <visual><binding template=\"ToastGeneric\">\
         <text>Нужна помощь: {name}</text><text>{line}</text><text>Нажмите, чтобы подключиться</text>\
         </binding></visual>\
         <actions><action content=\"Подключиться\" activationType=\"protocol\" arguments=\"rustdesk://connection/new/{peer}\"/>\
         <action content=\"Закрыть\" activationType=\"system\" arguments=\"dismiss\"/></actions>\
         <audio src=\"ms-winsoundevent:Notification.Reminder\"/></toast>"
    );
    match show_toast(&xml) {
        Ok(()) => log::info!("rkz: help request of {} announced", peer),
        Err(e) => log::warn!("rkz: help notification not shown: {}", e),
    }
}

fn show_toast(xml: &str) -> windows::core::Result<()> {
    use windows::{
        core::HSTRING,
        Data::Xml::Dom::XmlDocument,
        UI::Notifications::{ToastNotification, ToastNotificationManager},
    };
    // the same sender the program's other notifications use
    const APP_ID: &str =
        "{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\WindowsPowerShell\\v1.0\\powershell.exe";
    let doc = XmlDocument::new()?;
    doc.LoadXml(&HSTRING::from(xml))?;
    let toast = ToastNotification::CreateToastNotification(&doc)?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))?.Show(&toast)
}

// ---------------------------------------------------------------- one-time passes

/// Passes the panel issued for this computer within the last minute: (number, value, whose, and
/// the name to show the person at this computer: the panel's name of the computer the administrator
/// connects from, empty when the panel does not know it).
pub async fn passes() -> Vec<(i64, String, String, String)> {
    let n = nonce();
    let (id, uuid) = me();
    let Ok(answer) = ask("api/agent/pass", json!({"id": id, "uuid": uuid, "nonce": n})).await else {
        return Vec::new();
    };
    let Some(signed) = open_signed(&answer, &n) else {
        return Vec::new();
    };
    signed["passes"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|p| {
                    Some((
                        p["n"].as_i64()?,
                        p["t"].as_str()?.to_owned(),
                        p["by"].as_str().unwrap_or("").to_owned(),
                        p["who"].as_str().unwrap_or("").to_owned(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Tells the panel the pass was used: it stops working and the entry goes to the journal.
pub async fn pass_used(n: i64) {
    let (id, uuid) = me();
    let _ = ask("api/agent/pass", json!({"id": id, "uuid": uuid, "used": n})).await;
}

/// `--rkz-selftest [pass]`: checks the signed channel to the panel from this computer and writes
/// what it saw to %TEMP%\rkz-selftest.txt. Pass values are never written, only whether the one
/// given on the command line is among them.
#[tokio::main(flavor = "current_thread")]
pub async fn selftest(args: &[String]) {
    let n = nonce();
    let (id, uuid) = me();
    let mut out = format!("id {}\n", id);
    match ask("api/agent/pass", json!({"id": id, "uuid": uuid, "nonce": n})).await {
        Err(e) => out += &format!("panel: no answer: {}\n", e),
        Ok(answer) => {
            out += &format!("panel: answered, signed part present: {}\n", answer["signed"].is_string());
            out += &format!("signature for another request rejected: {}\n", open_signed(&answer, &nonce()).is_none());
            match open_signed(&answer, &n) {
                None => out += "signature: WRONG\n",
                Some(signed) => {
                    out += "signature: ok\n";
                    let list = signed["passes"].as_array().cloned().unwrap_or_default();
                    out += &format!("passes for this computer: {}\n", list.len());
                    if let Some(want) = args.get(1) {
                        let hit = list.iter().find(|p| p["t"].as_str() == Some(want.as_str()));
                        out += &format!(
                            "given pass known: {}{}\n",
                            hit.is_some(),
                            hit.map(|p| format!(", issued to {}", p["by"].as_str().unwrap_or("")))
                                .unwrap_or_default()
                        );
                    }
                }
            }
        }
    }
    let _ = std::fs::write(std::env::temp_dir().join("rkz-selftest.txt"), out);
}
