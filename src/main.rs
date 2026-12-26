use std::process::ExitCode;

use pannier::{settings::Settings, telemetry};

#[tokio::main]
async fn main() -> ExitCode {
    let settings = match Settings::load() {
        Ok(settings) => settings,
        Err(report) => {
            // The logger is configured by the settings that just failed to load.
            #[allow(clippy::print_stderr)]
            {
                eprintln!("{report:?}");
            }
            return ExitCode::FAILURE;
        }
    };
    telemetry::init(&settings.log);
    match pannier::run(settings).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(report) => {
            tracing::error!(error = ?report, "pannier stopped");
            ExitCode::FAILURE
        }
    }
}
