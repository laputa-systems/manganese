use std::path::PathBuf;
use std::process::ExitCode;

use profile_preferences::Preferences;

const STAGED: u8 = 23;

fn main() -> ExitCode {
    let Some(profile) = std::env::args_os().nth(1).map(PathBuf::from) else {
        eprintln!("usage: interrupted-preferences PROFILE");
        return ExitCode::from(2);
    };
    let mut preferences = Preferences::load(&profile).expect("the original Preferences loads");
    preferences.set_adblock(true).expect("the toggled flag is set");
    let staged = preferences.stage().expect("the temporary file is written and fsynced");
    eprintln!("interrupted-preferences: staged {} and stopped before the rename", staged.temporary_path().display());
    ExitCode::from(STAGED)
}
