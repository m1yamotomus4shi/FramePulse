//! BIOS update issues: what to do before flashing, which settings an update can reset, and (only when asked)
//! a Windows Hello PIN / TPM check. Read-only. Never advises clearing the TPM or deleting key folders.
use std::collections::{BTreeSet, HashMap};

use regex::Regex;
use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;
use wmi::{AuthLevel, Variant, WMIConnection};

use crate::events;
use crate::findings::{Finding, Severity::*};
use crate::scan::Inventory;

const CAT: &str = "BIOS update";

/// First instance of a class in one of the protected namespaces. These answer administrators only.
fn secure_row(namespace: &str, query: &str) -> Option<HashMap<String, Variant>> {
    let wmi = WMIConnection::with_namespace_path(namespace).ok()?;
    wmi.set_proxy_blanket(AuthLevel::PktPrivacy).ok()?;
    wmi.raw_query::<HashMap<String, Variant>>(query).ok()?.into_iter().next()
}

fn secure_boot() -> Option<bool> {
    RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey("SYSTEM\\CurrentControlSet\\Control\\SecureBoot\\State").ok()?
        .get_value::<u32, _>("UEFISecureBootEnabled").ok().map(|v| v != 0)
}

/// Some(true) = BitLocker protects the Windows drive. None = could not be read (needs admin).
fn bitlocker() -> Option<bool> {
    let drive = std::env::var("SystemDrive").ok().filter(|d| d.len() == 2)?;
    let row = secure_row("root\\cimv2\\Security\\MicrosoftVolumeEncryption",
        &format!("SELECT ProtectionStatus FROM Win32_EncryptableVolume WHERE DriveLetter = '{drive}'"))?;
    match row.get("ProtectionStatus")? {
        Variant::I4(v) => (*v <= 1).then_some(*v == 1),
        Variant::UI4(v) => (*v <= 1).then_some(*v == 1),
        _ => None,
    }
}

/// The settings a BIOS update commonly puts back to default, as Windows sees them now.
pub fn current_settings(inv: &Inventory, secure_boot: Option<bool>) -> Vec<(&'static str, String)> {
    let unknown = || "could not be read".to_string();
    let speeds: BTreeSet<u32> = inv.modules.iter().filter_map(|m| m.speed).collect();
    vec![
        ("Memory speed", if speeds.is_empty() { unknown() } else {
            speeds.iter().map(|s| format!("{s} MT/s")).collect::<Vec<_>>().join(" / ") }),
        ("Processor cores / threads", if inv.cores == 0 { unknown() } else { format!("{} / {}", inv.cores, inv.threads) }),
        ("Graphics slot, highest PCIe generation", inv.nv.as_ref().and_then(|n| n.gen_max).map_or_else(unknown, |g| format!("Gen {g}"))),
        ("Resizable BAR", inv.nv.as_ref().and_then(|n| n.bar1_mib).map_or_else(unknown, |m| if m > 256 { "On".into() } else { "Off".into() })),
        ("Secure Boot", secure_boot.map_or_else(unknown, |on| if on { "On".into() } else { "Off".into() })),
    ]
}

fn prep(bitlocker: Option<bool>) -> Finding {
    let status = match bitlocker {
        Some(true) => "BitLocker is on for the Windows drive.",
        Some(false) => "BitLocker is off for the Windows drive.",
        None => "BitLocker state could not be read (it needs Admin mode).",
    };
    let last = match bitlocker {
        Some(false) => "If you ever turn BitLocker on, suspend it for one restart before flashing.",
        _ => "If BitLocker is on, right before flashing run this in an admin PowerShell: Suspend-BitLocker -MountPoint $env:SystemDrive -RebootCount 1",
    };
    Finding::new("bios_prep", Tip, CAT, "Before the next BIOS update: protect your sign-in")
        .what(status)
        .why("A BIOS flash can reset the firmware TPM. With BitLocker on, that brings up a recovery-key prompt.")
        .steps(&["Know your account password, so a lost PIN is only an inconvenience.",
            "If BitLocker is on, check that your recovery key is saved (account.microsoft.com/devices/recoverykey).", last])
}

fn resettable(settings: &[(&str, String)]) -> Finding {
    Finding::new("bios_settings", Tip, CAT, "Settings a BIOS update can reset: note them first")
        .what(settings.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join("\n"))
        .why("A flash usually loads the BIOS defaults, so memory profiles and other choices have to be set again.")
        .steps(&["Click SAVE REPORT before updating; these values are written into it.",
            "After updating, open this tab again and compare.",
            "Photograph your BIOS screens too: not every setting can be seen from Windows."])
}

/// The items every PC gets.
pub fn analyze(inv: &Inventory) -> Vec<Finding> {
    vec![prep(bitlocker()), resettable(&current_settings(inv, secure_boot()))]
}

// ---- Optional PIN / TPM check, run only when the user asks for it ----

/// Error codes meaning the PIN's key, or the TPM that holds it, cannot be used.
const KEY_CODES: [(&str, &str); 8] = [("0x80090016", "key set does not exist"), ("0x80090030", "TPM device not ready"),
    ("0x80090011", "key object not found"), ("0x80090027", "invalid key parameter"), ("0x80090034", "encryption failed"),
    ("0x80090029", "not supported by the TPM"), ("0xc000a002", "crypto provider error"), ("0x80280400", "TPM error")];

const HELLO_LOGS: [(&str, &str); 2] = [("Microsoft-Windows-HelloForBusiness/Operational", "Level=1 or Level=2 or Level=3"),
    ("Microsoft-Windows-User Device Registration/Admin", "Level=1 or Level=2")];

/// Known key error codes mentioned in one event. Only the codes are kept: these events can name accounts.
fn key_codes(xml: &str) -> Vec<&'static str> {
    let found = Regex::new(r"0x[0-9a-fA-F]{8}").unwrap();
    let in_event: BTreeSet<String> = found.find_iter(xml).map(|m| m.as_str().to_lowercase()).collect();
    KEY_CODES.iter().filter(|(c, _)| in_event.contains(*c)).map(|(c, _)| *c).collect()
}

const REPIN: [&str; 5] = [
    "First confirm you can still sign in with your account password. That is your way back in.",
    "Settings > Accounts > Sign-in options > PIN (Windows Hello) > 'I forgot my PIN' (or Change PIN if it still works).",
    "If that fails: on the same page choose Remove, restart, then Set up. Windows creates a new key in the TPM.",
    "On the lock screen, 'Sign-in options' lets you pick the password if the PIN is broken.",
    "Do NOT clear the TPM (Clear-Tpm, tpm.msc or BIOS 'Erase fTPM') and do not delete the Ngc folder: both destroy keys and are not needed to reset a PIN."];

fn tpm_finding(state: Option<(bool, bool)>) -> Finding {
    match state {
        Some((true, true)) => Finding::good("tpm", CAT, "TPM is present, enabled and activated", ""),
        Some(_) => Finding::new("tpm", Critical, CAT, "TPM problem: present but not fully enabled")
            .why("The PIN, and anything else protected by the TPM, may not work.")
            .steps(&["Save your BitLocker recovery key first if BitLocker is on.",
                "BIOS: confirm AMD fTPM / Intel PTT is Enabled. Restart and check again.",
                "If Windows asks to clear the TPM, stop and back up keys and data first."]),
        None => Finding::new("tpm", Tip, CAT, "TPM state could not be read")
            .what("This needs Admin mode. It can also mean the TPM is switched off.")
            .steps(&["Run FramePulse in Admin mode, or open tpm.msc."]),
    }
}

fn pin_finding(events: usize, codes: &BTreeSet<&'static str>, unread: usize) -> Finding {
    if events > 0 {
        let named: Vec<String> = codes.iter().map(|c| format!("{c} ({})", KEY_CODES.iter().find(|k| k.0 == *c).map_or("", |k| k.1))).collect();
        Finding::new("pin_key_error", Warning, CAT, format!("PIN / TPM key errors logged ({events})"))
            .what(format!("Codes: {}. Newest 200 entries of each log, any date.", named.join(", ")))
            .why("The PIN only unlocks a key stored in the TPM. A BIOS flash or CMOS reset can reset it, and the old key no longer opens. \
                  Old entries do not mean there is a problem today.")
            .steps(&REPIN)
    } else if unread > 0 {
        Finding::new("pin_logs", Tip, CAT, "Some Windows Hello logs could not be read").steps(&["Run FramePulse in Admin mode."])
    } else {
        Finding::good("pin_logs", CAT, "No PIN / TPM key errors in the Windows Hello logs", "")
    }
}

fn pin_check_now() -> Vec<Finding> {
    let tpm = secure_row("root\\cimv2\\Security\\MicrosoftTpm", "SELECT IsEnabled_InitialValue, IsActivated_InitialValue FROM Win32_Tpm")
        .map(|r| (r.get("IsEnabled_InitialValue") == Some(&Variant::Bool(true)), r.get("IsActivated_InitialValue") == Some(&Variant::Bool(true))));
    let (mut hits, mut codes, mut unread) = (0, BTreeSet::new(), 0);
    for (channel, levels) in HELLO_LOGS {
        match events::run_query(channel, &format!("*[System[({levels})]]"), 200) {
            Ok(xmls) => for found in xmls.iter().map(|x| key_codes(x)).filter(|c| !c.is_empty()) {
                hits += 1;
                codes.extend(found);
            },
            Err(denied) => unread += denied as usize, // a log that does not exist is a clean result
        }
    }
    vec![tpm_finding(tpm), pin_finding(hits, &codes, unread)]
}

/// Runs on its own thread: the window's thread uses a different COM mode than Windows queries need.
pub fn pin_check() -> Vec<Finding> {
    std::thread::spawn(pin_check_now).join().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::{Module, Nv};

    #[test]
    fn current_settings_show_values_and_admit_unknowns() {
        let mut inv = Inventory { cores: 6, threads: 12, ..Default::default() };
        inv.modules = vec![Module { speed: Some(6000), ..Default::default() }; 2];
        inv.nv = Some(Nv { gen_max: Some(5), bar1_mib: Some(16384), ..Default::default() });
        let text = resettable(&current_settings(&inv, None)).what;
        for part in ["Memory speed: 6000 MT/s", "6 / 12", "Gen 5", "Resizable BAR: On", "Secure Boot: could not be read"] {
            assert!(text.contains(part), "{part}\n{text}");
        }
    }

    #[test]
    fn only_key_error_codes_are_picked_out_of_an_event() {
        assert_eq!(key_codes("<Data>failed 0x80090016 for someone@example.com (0x00000001)</Data>"), vec!["0x80090016"]);
        assert!(key_codes("<Data>0x80070005</Data>").is_empty());
    }

    #[test]
    fn the_pin_advice_never_clears_the_tpm() {
        let f = pin_finding(2, &BTreeSet::from(["0x80090030"]), 0);
        assert!(f.severity == Warning && f.what.contains("TPM device not ready"));
        assert!(f.steps.last().unwrap().starts_with("Do NOT clear the TPM"));
        assert_eq!(pin_finding(0, &BTreeSet::new(), 0).severity, Good);
    }

    #[test]
    fn the_pin_check_runs_on_this_pc() {
        assert_eq!(pin_check().len(), 2);
    }
}
