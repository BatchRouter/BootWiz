//! The file autounattend.xml, which answers questions of Windows Setup.
//! Windows looks for it at the top of the stick. Which settings there are is
//! described at learn.microsoft.com/windows-hardware/customize/desktop/unattend

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answers {
    /// Install on computers that Windows 11 calls too old.
    pub old_computers: bool,
    /// The name of a local account. Empty asks for a Microsoft account.
    pub account: String,
    /// Say no to the questions about privacy.
    pub quiet: bool,
    /// Do not encrypt the disk without asking.
    pub no_encryption: bool,
    /// The language and keyboard, such as "sv-SE". Empty asks.
    pub region: String,
}

impl Answers {
    /// Why the name cannot be the name of an account.
    pub fn problem(&self) -> Option<&'static str> {
        let name = self.account.trim();
        let taken = [
            "administrator",
            "guest",
            "system",
            "defaultaccount",
            "wdagutilityaccount",
            "none",
        ];
        if name.chars().count() > 20 {
            Some("The name can have up to 20 letters.")
        } else if name.contains(|c: char| c.is_control() || "\"/\\[]:;|=,+*?<>@%".contains(c))
            || name.ends_with('.')
        {
            Some("The name has a character that Windows does not allow.")
        } else if taken.contains(&name.to_lowercase().as_str()) {
            Some("Windows uses this name itself.")
        } else {
            None
        }
    }

    /// None when there is nothing to answer.
    pub fn file(&self, arch: &str) -> Option<String> {
        if *self == Self::default() {
            return None;
        }
        let name = escape(self.account.trim());
        let part = |name: &str, inside: &str| {
            format!(
                "    <component name=\"Microsoft-Windows-{name}\" processorArchitecture=\"{arch}\" \
                 publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\">\n{inside}    </component>\n"
            )
        };
        let commands = |list: &[String]| {
            let mut text = String::from("      <RunSynchronous>\n");
            for (at, command) in list.iter().enumerate() {
                text += &format!(
                    "        <RunSynchronousCommand wcm:action=\"add\"><Order>{}</Order><Path>{}</Path></RunSynchronousCommand>\n",
                    at + 1,
                    escape(command)
                );
            }
            text + "      </RunSynchronous>\n"
        };
        let add =
            |key: &str, value: &str| format!("reg add \"{key}\" /v {value} /t REG_DWORD /d 1 /f");
        let region = |with_setup: bool| {
            let tag = escape(&self.region);
            let mut text = String::new();
            for name in ["InputLocale", "SystemLocale", "UserLocale"] {
                text += &format!("      <{name}>{tag}</{name}>\n");
            }
            part(
                if with_setup {
                    "International-Core-WinPE"
                } else {
                    "International-Core"
                },
                &text,
            )
        };

        let (mut start, mut middle, mut end) = (String::new(), String::new(), String::new());
        if self.old_computers {
            let checks = ["BypassTPMCheck", "BypassSecureBootCheck", "BypassRAMCheck"];
            let list = checks.map(|check| add(r"HKLM\SYSTEM\Setup\LabConfig", check));
            // Setup wants to hear about the key. An empty one makes it ask.
            let key = "      <UserData><AcceptEula>true</AcceptEula><ProductKey><Key></Key><WillShowUI>OnError</WillShowUI></ProductKey></UserData>\n";
            start += &part("Setup", &(commands(&list) + key));
        }
        let mut list = Vec::new();
        if !name.is_empty() {
            list.push(add(
                r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\OOBE",
                "BypassNRO",
            ));
        }
        if self.no_encryption {
            list.push(add(
                r"HKLM\SYSTEM\CurrentControlSet\Control\BitLocker",
                "PreventDeviceEncryption",
            ));
        }
        if !list.is_empty() {
            middle += &part("Deployment", &commands(&list));
        }
        if !self.region.is_empty() {
            start += &region(true);
            end += &region(false);
        }
        let mut shell = String::new();
        if self.quiet || !name.is_empty() {
            shell += "      <OOBE>\n";
            if self.quiet {
                shell += "        <HideEULAPage>true</HideEULAPage>\n";
            }
            if !name.is_empty() {
                shell += "        <HideOnlineAccountScreens>true</HideOnlineAccountScreens>\n";
            }
            if self.quiet {
                shell += "        <ProtectYourPC>3</ProtectYourPC>\n";
            }
            shell += "      </OOBE>\n";
        }
        if !name.is_empty() {
            shell += &format!(
                "      <UserAccounts><LocalAccounts><LocalAccount wcm:action=\"add\"><Name>{name}</Name>\
                 <DisplayName>{name}</DisplayName><Group>Administrators</Group>\
                 <Password><Value></Value><PlainText>true</PlainText></Password>\
                 </LocalAccount></LocalAccounts></UserAccounts>\n"
            );
            // There is no password on the stick. This runs when somebody signs in
            // for the first time and makes Windows ask for a new one at the next.
            let ask = escape(&format!(
                "net user \"{}\" /logonpasswordchg:yes",
                self.account.trim()
            ));
            shell += &format!(
                "      <FirstLogonCommands><SynchronousCommand wcm:action=\"add\"><Order>1</Order>\
                 <CommandLine>{ask}</CommandLine></SynchronousCommand></FirstLogonCommands>\n"
            );
        }
        if !shell.is_empty() {
            end += &part("Shell-Setup", &shell);
        }

        let mut text = String::from(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<unattend xmlns=\"urn:schemas-microsoft-com:unattend\" \
             xmlns:wcm=\"http://schemas.microsoft.com/WMIConfig/2002/State\">\n",
        );
        for (pass, parts) in [
            ("windowsPE", start),
            ("specialize", middle),
            ("oobeSystem", end),
        ] {
            if !parts.is_empty() {
                text += &format!("  <settings pass=\"{pass}\">\n{parts}  </settings>\n");
            }
        }
        Some(text + "</unattend>\n")
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The language of this computer, such as "sv-SE".
pub fn region() -> Option<String> {
    #[cfg(not(windows))]
    let name = ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()))?;
    #[cfg(windows)]
    let name = {
        let mut name = [0; 85];
        // SAFETY: the length says how much room there is.
        let len = unsafe {
            windows_sys::Win32::Globalization::GetUserDefaultLocaleName(name.as_mut_ptr(), 85)
        };
        String::from_utf16_lossy(&name[..usize::try_from(len).ok()?.checked_sub(1)?])
    };
    let name = name.split(['.', '@']).next()?.replace('_', "-");
    let (language, country) = name.split_once('-')?;
    let letters = |part: &str| {
        (2..=3).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_alphabetic())
    };
    (letters(language) && letters(country)).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_become_a_file_that_windows_can_read() {
        assert_eq!(Answers::default().file("amd64"), None);
        let all = Answers {
            old_computers: true,
            account: " Eva & Bo ".into(),
            quiet: true,
            no_encryption: true,
            region: "sv-SE".into(),
        };
        let text = all.file("arm64").unwrap();
        assert!(all.problem().is_none());
        assert!(text.contains("<Name>Eva &amp; Bo</Name>"));
        assert!(text.contains("net user &quot;Eva &amp; Bo&quot;"));
        assert!(text.contains("processorArchitecture=\"arm64\"") && !text.contains("amd64"));
        // Every element that opens also closes, in the right order.
        let mut open = Vec::new();
        for tag in text.split('<').skip(2) {
            let tag = tag.split('>').next().unwrap();
            match tag.strip_prefix('/') {
                Some(name) => assert_eq!(open.pop(), Some(name)),
                None => open.push(tag.split(' ').next().unwrap()),
            }
        }
        assert_eq!(open, Vec::<&str>::new());
        for pass in ["windowsPE", "specialize", "oobeSystem"] {
            assert_eq!(text.matches(&format!("pass=\"{pass}\"")).count(), 1);
        }
    }

    #[test]
    fn only_what_was_chosen_is_answered() {
        let old = Answers {
            old_computers: true,
            ..Default::default()
        }
        .file("amd64")
        .unwrap();
        assert!(
            old.contains("BypassTPMCheck")
                && !old.contains("oobeSystem")
                && !old.contains("LocalAccount")
        );
        let quiet = Answers {
            quiet: true,
            ..Default::default()
        }
        .file("amd64")
        .unwrap();
        assert!(
            quiet.contains("ProtectYourPC")
                && !quiet.contains("windowsPE")
                && !quiet.contains("NRO")
        );
    }

    #[test]
    fn names_that_windows_refuses_are_named() {
        for bad in ["a/b", "Guest", "abcdefghijklmnopqrstu", "a%b", "x."] {
            assert!(
                Answers {
                    account: bad.into(),
                    ..Default::default()
                }
                .problem()
                .is_some(),
                "{bad}"
            );
        }
        assert!(
            Answers {
                account: "Åsa".into(),
                ..Default::default()
            }
            .problem()
            .is_none()
        );
    }
}
