//! Known answers: values that MobaXterm Home 26.7 itself wrote on a test machine. The master password and the password
//! were made up for this file and open nothing else.

use myxterm_moba_secrets::{Bad, Check, Key, Sealed};

const MASTER: &str = "QA317f75939e97d94fd9ad06ac";
const PLAIN: &str = "QA21262b9ee4a029de";
const INI_CHECK: &str = "_@wcU0YKY+IiMtxEFWBMSQOCgU5eNlnZRzud3ERl4Q2q/XaGZcXdu6M=";
const INI_BASIC: &str = "_@J2wN0TuZSV+zcGVRxY4M99ineXDc4tr4dtR5GsFPsS";
const INI_UNICODE: &str = "_@Pky5rE1cHvfA5s8A73ztwKthOoMyrSp9CQpIpMrMQRcy9A";
const REG_CHECK: &str = "_@0MzaUYOBv5Zkl60F+0FC3uMHaRp9lZwqJlVgbXNnqTcTfEiI4bdw==";
const REG_BASIC: &str = "_@OB+sOWXIDQTYF+UDOGwPmyllmFUsI8jx3BbdUpWtpf";

fn sealed(v: &str) -> Sealed {
    Sealed::parse(v).expect("a value MobaXterm wrote")
}

#[test]
fn values_from_the_ini_file_and_from_the_registry() {
    let key = Key::derive(MASTER.as_bytes());
    for (check, value) in [(INI_CHECK, INI_BASIC), (REG_CHECK, REG_BASIC)] {
        assert_eq!(key.check(&sealed(check)), Check::Right);
        let text = key.open(&sealed(value)).expect("opens");
        assert!(text.as_slice() == PLAIN.as_bytes());
    }
    // Written with letters outside ASCII: left out, not guessed.
    assert_eq!(key.open(&sealed(INI_UNICODE)), Err(Bad::NotPlain));
}

#[test]
fn a_wrong_master_password_is_known_as_wrong() {
    for wrong in ["", "x", &MASTER[1..], &format!("{MASTER} ")] {
        let key = Key::derive(wrong.as_bytes());
        assert_eq!(key.check(&sealed(INI_CHECK)), Check::Wrong);
        assert_eq!(key.check(&sealed(REG_CHECK)), Check::Wrong);
    }
}

/// The right password with a check entry of another shape isn't called a wrong password.
#[test]
fn another_check_text_is_another_version() {
    let key = Key::derive(MASTER.as_bytes());
    assert_eq!(key.check(&sealed(INI_BASIC)), Check::UnknownVersion);
}
