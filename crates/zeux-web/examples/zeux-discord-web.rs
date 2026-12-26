//! The plugin tests/discord.rs tries the browser with (an example, so that Cargo builds it as a
//! program for that test).

fn main() {
    zeux_plugin::serve(zeux_discord_web::DiscordWeb)
}
