//! Guest sign-in: valid name and uniqueness (robust-protocol §12.3, §12.4).

/// Why a name is invalid (the rules of `UsernameHelpers.IsNameValid`, §12.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameError {
    Empty,
    TooShort,
    TooLong,
    InvalidCharacter,
}

/// Name length is from 3 to 31 UTF-16 characters inclusive.
pub const NAME_LENGTH_MIN: usize = 3;
pub const NAME_LENGTH_MAX: usize = 31;

impl NameError {
    /// Text for the player. For `TooShort` the reference has no text ("Unknown reason"); we give our own clear one
    /// (robust-protocol §17, note 3).
    pub fn text(self) -> &'static str {
        match self {
            Self::Empty => "Username can't be empty.",
            Self::TooShort => "Username is too short (at least 3 characters).",
            Self::TooLong => "Username is too long.",
            Self::InvalidCharacter => {
                "Contains invalid characters. Only use A-Z, 0-9 and underscores."
            }
        }
    }

    /// Disconnect reason that the client shows to the player.
    pub fn disconnect_reason(self) -> String {
        format!("Username is invalid ({}).", self.text())
    }
}

/// Name check in the reference order: empty → too short → too long → invalid character. The characters are
/// Latin letters, digits and `_`; unlike the .NET regular expression, a trailing newline is not
/// allowed.
pub fn validate_user_name(name: &str) -> Result<(), NameError> {
    let units = name.encode_utf16().count();
    if units == 0 {
        Err(NameError::Empty)
    } else if units < NAME_LENGTH_MIN {
        Err(NameError::TooShort)
    } else if units > NAME_LENGTH_MAX {
        Err(NameError::TooLong)
    } else if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        Err(NameError::InvalidCharacter)
    } else {
        Ok(())
    }
}

/// Unique name among the taken ones: `Name`, `Name_2`, `Name_3`... The comparison is case-sensitive. With a suffix
/// the name may become longer than 31 characters; there is no re-check, as in the reference.
pub fn unique_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_owned();
    }
    (2u32..)
        .map(|n| format!("{name}_{n}"))
        .find(|candidate| !taken(candidate))
        .expect("endless suffix search")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_rules_match_reference_probe() {
        // The set of probes and their outcomes come from the handshake rejection observations.
        assert_eq!(validate_user_name(""), Err(NameError::Empty));
        for short in ["a", "ab", "1", "_", "__", "é", "日本"] {
            assert_eq!(
                validate_user_name(short),
                Err(NameError::TooShort),
                "{short}"
            );
        }
        for valid in [
            "aaa",
            "___",
            "ABC",
            "Rec1",
            "Tester",
            "abc_123",
            "AbC_9",
            "Ab_Cd",
            "ABCDEFGHIJKLMNOPQRSTUVWXYZ_0123",
        ] {
            assert_eq!(validate_user_name(valid), Ok(()), "{valid}");
        }
        assert_eq!(validate_user_name(&"a".repeat(31)), Ok(()));
        for long in [32, 33, 64] {
            assert_eq!(
                validate_user_name(&"a".repeat(long)),
                Err(NameError::TooLong)
            );
        }
        for bad in [
            "a b",
            "a-b",
            "a.b",
            "τεστ",
            " Tester",
            "Tester ",
            "a@b",
            "localhost@x",
            "a\0b",
            // The reference lets this through (a quirk of the .NET regular expression); we do not.
            "abc\n",
        ] {
            assert_eq!(
                validate_user_name(bad),
                Err(NameError::InvalidCharacter),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn reason_texts() {
        assert_eq!(
            NameError::InvalidCharacter.disconnect_reason(),
            "Username is invalid (Contains invalid characters. Only use A-Z, 0-9 and underscores.)."
        );
        assert!(
            NameError::TooShort
                .disconnect_reason()
                .starts_with("Username is invalid (")
        );
    }

    #[test]
    fn suffixes_are_case_sensitive() {
        let taken = ["Tester", "Tester_2"];
        assert_eq!(unique_name("Tester", |n| taken.contains(&n)), "Tester_3");
        assert_eq!(unique_name("tester", |n| taken.contains(&n)), "tester");
        assert_eq!(unique_name("Other", |n| taken.contains(&n)), "Other");
    }
}
