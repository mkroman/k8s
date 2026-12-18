//! The changes command implementation.

use astrarium_selection::changes::{ChangesConfig, ChangesRequest, ScopeName, evaluate};
use astrarium_suite::Revision;
use miette::{IntoDiagnostic, Result, miette};

use crate::cli::ChangesArgs;

use super::render;

/// Evaluates or lists repository change scopes.
pub(crate) async fn run(args: &ChangesArgs) -> Result<()> {
    let config = ChangesConfig::load(&args.changes_config).into_diagnostic()?;

    if args.list_scopes {
        let names = config.scope_names();
        if args.json {
            println!(
                "{}",
                serde_json::to_string_pretty(&names).into_diagnostic()?
            );
        } else {
            for name in names {
                println!("{name}");
            }
        }
        return Ok(());
    }

    let scope = args
        .scope
        .as_deref()
        .ok_or_else(|| miette!("--scope is required unless --list-scopes is used"))?;
    let scope = ScopeName::new(scope.to_owned()).into_diagnostic()?;
    let base = args
        .base
        .as_ref()
        .map(|value| Revision::new(value.clone()))
        .transpose()
        .into_diagnostic()?;
    let head = args
        .head
        .as_ref()
        .map(|value| Revision::new(value.clone()))
        .transpose()
        .into_diagnostic()?;
    let request = ChangesRequest {
        scope,
        config_path: args.changes_config.clone(),
        base,
        head,
        github: args.github,
        all: args.all,
    };
    let report = evaluate(&config, &request).await.into_diagnostic()?;

    if report.uncertain {
        for reason in &report.reasons {
            if let astrarium_selection::changes::Reason::Uncertain { message } = reason {
                eprintln!("warning: {message}");
            }
        }
    }

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).into_diagnostic()?
        );
    } else {
        print!("{}", render::summary(&report));
    }
    Ok(())
}
