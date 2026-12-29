// Windows: transcribe.cpp needs the Microsoft Visual C++ 2015–2022 runtime (x64) 14.40 or newer.

pub const VC_REDIST_URL: &str = "https://aka.ms/vs/17/release/vc_redist.x64.exe";
pub const VC_MIN: (u32, u32) = (14, 40);

#[cfg(target_os = "windows")]
const REG_KEY: &str = r"HKLM\SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VcFailReason {
    Missing,
    Old(String),
}

pub type VcCheck = Result<(), VcFailReason>;

/// Version from `reg query` output (e.g. "Version    REG_SZ    v14.40.33810.00"), or None.
pub fn parse_reg_version(out: &str) -> Option<(u32, u32, u32)> {
    for line in out.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        for w in tokens.windows(3) {
            if w[0].eq_ignore_ascii_case("Version") && w[1].eq_ignore_ascii_case("REG_SZ") {
                let ver = w[2].trim_start_matches(['v', 'V']);
                let mut parts = ver.split('.');
                let major: u32 = parts.next()?.parse().ok()?;
                let minor: u32 = parts.next()?.parse().ok()?;
                let patch: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
                return Some((major, minor, patch));
            }
        }
    }
    None
}

pub fn is_new_enough(v: (u32, u32, u32)) -> bool {
    v.0 > VC_MIN.0 || (v.0 == VC_MIN.0 && v.1 >= VC_MIN.1)
}

pub fn judge(version: Option<(u32, u32, u32)>, dll_present: bool) -> VcCheck {
    if let Some(v) = version {
        if is_new_enough(v) {
            Ok(())
        } else {
            Err(VcFailReason::Old(format!("{}.{}.{}", v.0, v.1, v.2)))
        }
    } else if dll_present {
        Ok(())
    } else {
        Err(VcFailReason::Missing)
    }
}

pub fn check_vc_runtime() -> VcCheck {
    #[cfg(not(target_os = "windows"))]
    {
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        use std::path::PathBuf;
        use std::process::Command;

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = Command::new("reg")
            .args(["query", REG_KEY, "/v", "Version"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();

        let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        let dll = PathBuf::from(sys_root)
            .join("System32")
            .join("vcruntime140_1.dll");
        judge(parse_reg_version(&out), dll.exists())
    }
}

pub fn vc_message(c: &VcCheck) -> String {
    match c {
        Ok(()) => String::new(),
        Err(VcFailReason::Old(ver)) => format!(
            "Microsoft Visual C++ ランタイムが古いです（{}、14.40 以上が必要）。インストールしてから Enaga を再起動してください: {}",
            ver, VC_REDIST_URL
        ),
        Err(VcFailReason::Missing) => format!(
            "Microsoft Visual C++ ランタイム（x64）が入っていません。インストールしてから Enaga を再起動してください: {}",
            VC_REDIST_URL
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_registry_and_judges_versions() {
        let sample = "\r\nHKEY_LOCAL_MACHINE\\SOFTWARE\\...\\x64\r\n    Version    REG_SZ    v14.40.33810.00\r\n";
        assert_eq!(parse_reg_version(sample), Some((14, 40, 33810)));
        assert!(is_new_enough((14, 40, 0)));
        assert!(is_new_enough((15, 0, 0)));
        assert!(!is_new_enough((14, 38, 0)));

        assert_eq!(judge(Some((14, 40, 0)), false), Ok(()));
        assert_eq!(
            judge(Some((14, 36, 0)), true),
            Err(VcFailReason::Old("14.36.0".to_string()))
        );
        assert_eq!(judge(None, true), Ok(()));
        assert_eq!(judge(None, false), Err(VcFailReason::Missing));

        assert_eq!(vc_message(&Ok(())), "");
        assert!(vc_message(&Err(VcFailReason::Missing)).contains("Visual C++"));
        assert!(vc_message(&Err(VcFailReason::Missing)).contains("aka.ms"));
        assert!(
            vc_message(&Err(VcFailReason::Old("14.29.30133".to_string()))).contains("14.29.30133")
        );
        #[cfg(not(target_os = "windows"))]
        assert_eq!(check_vc_runtime(), Ok(()));
    }
}
