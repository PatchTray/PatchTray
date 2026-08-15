#![cfg_attr(windows, windows_subsystem = "windows")]
#![deny(unsafe_op_in_unsafe_fn)]

//! Production binary entry point for the PatchTray Evergreen Installer.
//!
//! Binary artifact: `PatchTrayInstaller.exe`
//!
//! Handles command-line arguments (--help, --version) without network activity,
//! and initiates the secure acquisition lifecycle.

use patchtray_installer::generated;
use patchtray_installer_core::{ExitOutcome, FatalErrorCode};
use std::ffi::OsString;
use std::process::ExitCode;

/// Internal execution action for command-line evaluation in the production entry point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProductionAction {
    /// Standard lifecycle outcome defined by core.
    Outcome(ExitOutcome),
    /// Bare invocation: initiate production acquisition lifecycle.
    RunAcquisition,
}

fn main() -> ExitCode {
    if let Err(hardening_err) = patchtray_installer::initialize_process_hardening() {
        return ExitCode::from(hardening_err.exit_code() as u8);
    }

    let args_os: Vec<OsString> = std::env::args_os().collect();
    let action = handle_arguments(&args_os);
    match action {
        ProductionAction::Outcome(outcome) => ExitCode::from(outcome.exit_code() as u8),
        ProductionAction::RunAcquisition => match patchtray_installer::run_production_lifecycle() {
            Ok(outcome) => ExitCode::from(outcome.exit_code() as u8),
            Err(err) => {
                eprintln!("{err}");
                ExitCode::from(err.code().exit_code() as u8)
            }
        },
    }
}

/// Evaluates command-line arguments and returns the corresponding production action.
pub fn handle_arguments(args: &[OsString]) -> ProductionAction {
    if args.len() <= 1 {
        return ProductionAction::RunAcquisition;
    }

    if args.len() == 2 {
        if let Some(arg_str) = args[1].to_str() {
            if arg_str == "--help" {
                print_help();
                return ProductionAction::Outcome(ExitOutcome::HelpOrVersionDisplayed);
            }
            if arg_str == "--version" {
                print_version();
                return ProductionAction::Outcome(ExitOutcome::HelpOrVersionDisplayed);
            }
        }
    }

    eprintln!("Invalid command-line arguments. Run with --help for supported options.");
    ProductionAction::Outcome(ExitOutcome::Failure(
        FatalErrorCode::InvalidCommandArguments,
    ))
}

fn print_help() {
    println!("PatchTray Installer {}", generated::LAUNCHER_VERSION);
    println!();
    println!("USAGE:");
    println!("    PatchTrayInstaller.exe [OPTIONS]");
    println!();
    println!("OPTIONS:");
    println!("    --help       Display this help message and exit");
    println!("    --version    Display version information and exit");
    println!();
    println!(
        "For offline or manual installation, visit {}",
        generated::RECOVERY_URL
    );
}

fn print_version() {
    println!("PatchTray Installer {}", generated::LAUNCHER_VERSION);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_help_arguments_exact() {
        let args = vec![
            OsString::from("PatchTrayInstaller.exe"),
            OsString::from("--help"),
        ];
        assert_eq!(
            handle_arguments(&args),
            ProductionAction::Outcome(ExitOutcome::HelpOrVersionDisplayed)
        );
        match handle_arguments(&args) {
            ProductionAction::Outcome(outcome) => assert_eq!(outcome.exit_code(), 0),
            _ => panic!("Expected Outcome"),
        }
    }

    #[test]
    fn test_version_arguments_exact() {
        let args = vec![
            OsString::from("PatchTrayInstaller.exe"),
            OsString::from("--version"),
        ];
        assert_eq!(
            handle_arguments(&args),
            ProductionAction::Outcome(ExitOutcome::HelpOrVersionDisplayed)
        );
        match handle_arguments(&args) {
            ProductionAction::Outcome(outcome) => assert_eq!(outcome.exit_code(), 0),
            _ => panic!("Expected Outcome"),
        }
    }

    #[test]
    fn test_aliases_and_invalid_arguments_rejected() {
        let invalid_cases = [
            "-h",
            "-v",
            "/?",
            "/help",
            "--help ",
            "--VERSION",
            "--quiet",
            "--passive",
            "unknown",
        ];

        for &arg in &invalid_cases {
            let args = vec![
                OsString::from("PatchTrayInstaller.exe"),
                OsString::from(arg),
            ];
            assert_eq!(
                handle_arguments(&args),
                ProductionAction::Outcome(ExitOutcome::Failure(
                    FatalErrorCode::InvalidCommandArguments
                )),
                "Expected argument '{arg}' to be rejected with InvalidCommandArguments"
            );
            match handle_arguments(&args) {
                ProductionAction::Outcome(outcome) => assert_eq!(outcome.exit_code(), 2),
                _ => panic!("Expected Outcome"),
            }
        }
    }

    #[test]
    fn test_multiple_arguments_rejected() {
        let args = vec![
            OsString::from("PatchTrayInstaller.exe"),
            OsString::from("--help"),
            OsString::from("--version"),
        ];
        assert_eq!(
            handle_arguments(&args),
            ProductionAction::Outcome(ExitOutcome::Failure(
                FatalErrorCode::InvalidCommandArguments
            ))
        );
        match handle_arguments(&args) {
            ProductionAction::Outcome(outcome) => assert_eq!(outcome.exit_code(), 2),
            _ => panic!("Expected Outcome"),
        }
    }

    #[test]
    fn test_bare_invocation() {
        let args = vec![OsString::from("PatchTrayInstaller.exe")];
        assert_eq!(handle_arguments(&args), ProductionAction::RunAcquisition);

        let empty: Vec<OsString> = vec![];
        assert_eq!(handle_arguments(&empty), ProductionAction::RunAcquisition);
    }

    #[test]
    fn test_compiled_policy_constants() {
        assert_eq!(generated::LAUNCHER_VERSION, "1.0.0");
        assert_eq!(generated::COMPILED_MINIMUM_APP_VERSION, "0.5.6");
        assert_eq!(generated::MINIMUM_WINDOWS_BUILD, 19044);
        assert_eq!(generated::TARGET_ARCHITECTURE, "x86_64");
        assert_eq!(generated::ALL_FEED_KEYS.len(), 2);
        assert_eq!(generated::ALL_UPDATER_KEYS.len(), 2);
        assert_eq!(generated::FEED_ACTIVE_KEY.key_id, "E8789DFBA32A981A");
        assert_eq!(generated::UPDATER_ACTIVE_KEY.key_id, "ED033C690E578AE8");
    }
}
