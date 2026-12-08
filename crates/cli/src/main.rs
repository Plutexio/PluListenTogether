mod commands;
mod repl;

use clap::{Parser, Subcommand};

/// Console client for PluListenTogether.
#[derive(Parser)]
#[command(name = "plt-cli", version)]
struct Args {
    /// Server WebSocket URL, e.g. wss://listen.example.org/ws (saved to the settings).
    #[arg(long, global = true)]
    server: Option<String>,
    /// Server key, needed to create a session (saved to the settings).
    #[arg(long, global = true)]
    key: Option<String>,
    /// Your nick (saved to the settings).
    #[arg(long, global = true)]
    nick: Option<String>,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Create a session and enter it.
    Create { name: String, password: String },
    /// Join an existing session.
    Join { name: String, password: String },
    /// List the audio output devices.
    Devices,
    /// Log in to, out of, or check the Spotify account (outside a session).
    Spotify {
        #[command(subcommand)]
        action: SpotifyAction,
    },
    /// Play a 2 second 440 Hz tone to check the sound.
    Tone {
        #[arg(long)]
        device: Option<String>,
    },
}

#[derive(Subcommand)]
enum SpotifyAction {
    /// Log in through the browser; the credentials are saved locally.
    Login,
    /// Forget the saved credentials.
    Logout,
    /// Show the logged-in account.
    Whoami,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    match args.command {
        Cmd::Spotify { action } => {
            let cmd = match action {
                SpotifyAction::Login => commands::CliCmd::SpotifyLogin,
                SpotifyAction::Logout => commands::CliCmd::SpotifyLogout,
                SpotifyAction::Whoami => commands::CliCmd::SpotifyWhoami,
            };
            repl::spotify_account_command(&repl::spotify_account()?, &cmd).await
        }
        Cmd::Devices => repl::devices(),
        Cmd::Tone { device } => repl::tone(device).await,
        Cmd::Create { name, password } => {
            repl::session(args.server, args.key, args.nick, true, name, password).await
        }
        Cmd::Join { name, password } => {
            repl::session(args.server, args.key, args.nick, false, name, password).await
        }
    }
}
