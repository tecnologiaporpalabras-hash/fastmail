//! Dominios y prefijos de remitente que delatan correo masivo o automatico.
//!
//! Listas adaptadas de Velo (https://github.com/avihaymenahem/velo),
//! `src/services/categorization/ruleEngine.ts`, commit `ec47a7a`.
//! Copyright 2025 Velo Mail. Licencia Apache 2.0 (ver THIRD_PARTY_NOTICES.md).
//! Cambios: traducido a Rust; las categorias son las de esta app (redes sociales cuentan como
//! notificaciones); se quitan prefijos que en correo de empresa son personas o clientes reales
//! (`info`, `hello`, `sales`, `support`, `billing`, `account`, `shop`, `store`).

pub const SOCIAL_DOMAINS: [&str; 15] = [
    "facebookmail.com",
    "facebook.com",
    "twitter.com",
    "x.com",
    "linkedin.com",
    "instagram.com",
    "pinterest.com",
    "tiktok.com",
    "reddit.com",
    "snapchat.com",
    "tumblr.com",
    "nextdoor.com",
    "meetup.com",
    "discord.com",
    "mastodon.social",
];

pub const NEWSLETTER_DOMAINS: [&str; 14] = [
    "substack.com",
    "mailchimp.com",
    "convertkit.com",
    "beehiiv.com",
    "buttondown.email",
    "revue.email",
    "ghost.io",
    "tinyletter.com",
    "sendinblue.com",
    "mailerlite.com",
    "campaignmonitor.com",
    "constantcontact.com",
    "getresponse.com",
    "aweber.com",
];

pub const PROMO_PREFIXES: [&str; 6] = ["marketing", "promo", "promotions", "deals", "offers", "newsletter"];

pub const UPDATE_PREFIXES: [&str; 13] = [
    "noreply",
    "no-reply",
    "notifications",
    "notification",
    "notify",
    "alerts",
    "alert",
    "donotreply",
    "do-not-reply",
    "mailer-daemon",
    "postmaster",
    "verify",
    "notificaciones",
];

/// El dominio coincide o es un subdominio (`mail.linkedin.com`).
pub fn domain_in(domain: &str, list: &[&str]) -> bool {
    list.iter().any(|known| domain == *known || domain.ends_with(&format!(".{known}")))
}
