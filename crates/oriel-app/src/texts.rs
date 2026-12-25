//! The text of the app in the language of the user.

use std::collections::HashMap;
use std::sync::OnceLock;

use oriel_services::ServiceError;
use oriel_ui::gpui::SharedString;
pub use oriel_ui::i18n::Message;
use oriel_ui::i18n::{Arg, Locale};

macro_rules! texts {
    ($($name:ident = $key:literal,)*) => {
        /// Text that only the desktop app has. The rest is in [`Message`].
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Text { $($name,)* }
        impl Text {
            const fn key(self) -> &'static str {
                match self { $(Self::$name => $key,)* }
            }
            #[cfg(test)]
            const ALL: &[Self] = &[$(Self::$name,)*];
        }
    };
}

texts! {
    AccountClosed = "account.closed",
    AccountCreate = "account.create",
    AccountEmailNeeded = "account.emailNeeded",
    AccountExists = "account.exists",
    AccountMismatch = "account.mismatch",
    AccountOther = "account.other",
    AccountRepeat = "account.repeat",
    AccountSignedOut = "account.signedOut",
    AccountTooMany = "account.tooMany",
    AccountWeak = "account.weak",
    AccountWorking = "account.working",
    AppFailed = "app.failed",
    AppFolder = "app.folder",
    AppRunning = "app.running",
    AppSettings = "app.settings",
    AppTryAgain = "app.tryAgain",
    AppUnlocking = "app.unlocking",
    BiometricsAction = "biometrics.action",
    BiometricsAgain = "biometrics.again",
    BiometricsNoKeyring = "biometrics.noKeyring",
    BiometricsNotEnrolled = "biometrics.notEnrolled",
    BiometricsNotInstalled = "biometrics.notInstalled",
    BiometricsNotNow = "biometrics.notNow",
    BiometricsNotRecognized = "biometrics.notRecognized",
    BiometricsOff = "biometrics.off",
    BiometricsOffer = "biometrics.offer",
    BiometricsOnNoPin = "biometrics.onNoPin",
    BiometricsOnPin = "biometrics.onPin",
    BiometricsPin = "biometrics.pin",
    BiometricsPinField = "biometrics.pinField",
    BiometricsPinShort = "biometrics.pinShort",
    BiometricsTurnOff = "biometrics.turnOff",
    BiometricsTurnOn = "biometrics.turnOn",
    BiometricsUnavailable = "biometrics.unavailable",
    BiometricsUsePassword = "biometrics.usePassword",
    BiometricsWaiting = "biometrics.waiting",
    BiometricsWeak = "biometrics.weak",
    BiometricsWrongPin = "biometrics.wrongPin",
    CopyKey = "copy.key",
    CopyNumber = "copy.number",
    CopyPassword = "copy.password",
    CopyPublicKey = "copy.public_key",
    CopyTotp = "copy.totp",
    CopyUsername = "copy.username",
    EditAddField = "edit.addField",
    EditAddWebsite = "edit.addWebsite",
    EditCustomFields = "edit.customFields",
    EditDiscard = "edit.discard",
    EditDiscardConfirm = "edit.discardConfirm",
    EditFieldName = "edit.fieldName",
    EditFieldValue = "edit.fieldValue",
    EditFolder = "edit.folder",
    EditKeepEditing = "edit.keepEditing",
    EditKindBoolean = "edit.kind.boolean",
    EditKindHidden = "edit.kind.hidden",
    EditKindText = "edit.kind.text",
    EditName = "edit.name",
    EditNameNeeded = "edit.nameNeeded",
    EditNoFolder = "edit.noFolder",
    EditNotPublicKey = "edit.notPublicKey",
    EditRemove = "edit.remove",
    EditReprompt = "edit.reprompt",
    GeneratorAgain = "generator.again",
    GeneratorDigits = "generator.digits",
    GeneratorLength = "generator.length",
    GeneratorLowercase = "generator.lowercase",
    GeneratorPassphrase = "generator.passphrase",
    GeneratorPassword = "generator.password",
    GeneratorSymbols = "generator.symbols",
    GeneratorTitle = "generator.title",
    GeneratorUppercase = "generator.uppercase",
    GeneratorUse = "generator.use",
    GeneratorWords = "generator.words",
    ItemBack = "item.back",
    ItemToTrash = "item.toTrash",
    ItemDeleteConfirm = "item.deleteConfirm",
    ItemEdit = "item.edit",
    ItemNew = "item.new",
    ItemNotFound = "item.notFound",
    ItemOpen = "item.open",
    ItemProtected = "item.protected",
    ItemRestore = "item.restore",
    ListNone = "list.none",
    ListUnreadable = "list.unreadable",
    NavAll = "nav.all",
    NavApiKey = "nav.api_key",
    NavFavorites = "nav.favorites",
    NavFolders = "nav.folders",
    NavIdentity = "nav.identity",
    NavLogin = "nav.login",
    NavPaymentCard = "nav.payment_card",
    NavSecureNote = "nav.secure_note",
    NavSshKey = "nav.ssh_key",
    NavTags = "nav.tags",
    NavTrash = "nav.trash",
    SearchEmpty = "search.empty",
    SearchLabel = "search.label",
    SearchNone = "search.none",
    SearchResults = "search.results",
    SetupEmail = "setup.email",
    SetupExpired = "setup.expired",
    SetupInsecureServer = "setup.insecureServer",
    SetupInvalidServer = "setup.invalidServer",
    SetupRecoveryCode = "setup.recoveryCode",
    SetupSecondFactor = "setup.secondFactor",
    SetupServer = "setup.server",
    SetupServerHint = "setup.serverHint",
    SetupSignIn = "setup.signIn",
    SetupSigningIn = "setup.signingIn",
    SetupTotp = "setup.totp",
    SetupUseRecoveryCode = "setup.useRecoveryCode",
    SetupUseTotp = "setup.useTotp",
    SetupWrongCode = "setup.wrongCode",
    SetupWrongPassword = "setup.wrongPassword",
    ValueNo = "value.no",
    ValueYes = "value.yes",
}

type Catalog = HashMap<String, SharedString>;
static TEXTS: OnceLock<(Locale, Catalog)> = OnceLock::new();

fn catalog(locale: Locale) -> Catalog {
    let json = match locale {
        Locale::En => include_str!("../../../locales/en.json"),
        Locale::Es => include_str!("../../../locales/es.json"),
        Locale::De => include_str!("../../../locales/de.json"),
        Locale::Fr => include_str!("../../../locales/fr.json"),
        Locale::Pt => include_str!("../../../locales/pt.json"),
        Locale::It => include_str!("../../../locales/it.json"),
        Locale::Nl => include_str!("../../../locales/nl.json"),
        Locale::Pl => include_str!("../../../locales/pl.json"),
        Locale::Ru => include_str!("../../../locales/ru.json"),
        Locale::Ja => include_str!("../../../locales/ja.json"),
        Locale::Zh => include_str!("../../../locales/zh.json"),
        Locale::Ko => include_str!("../../../locales/ko.json"),
        Locale::Tr => include_str!("../../../locales/tr.json"),
    };
    // A test reads all of them.
    let texts: HashMap<String, String> = serde_json::from_str(json).unwrap_or_default();
    let texts = texts.into_iter();
    texts.map(|(key, text)| (key, text.into())).collect()
}

/// Chooses the language, such as `pt_BR.UTF-8`. English where there is no translation. Only counts
/// before the first text is used.
pub fn load(language: Option<&str>) {
    let locale = language.and_then(Locale::from_tag).unwrap_or_default();
    let _ = TEXTS.set((locale, catalog(locale)));
}

fn texts() -> &'static (Locale, Catalog) {
    TEXTS.get_or_init(|| (Locale::En, catalog(Locale::En)))
}

pub fn t(text: Text) -> SharedString {
    let key = text.key();
    texts().1.get(key).cloned().unwrap_or(key.into())
}

pub fn m(message: Message) -> SharedString {
    message.format(texts().0, &[]).into()
}

/// A text with the name of something in it.
pub fn named(text: Text, name: &str) -> SharedString {
    t(text).replace("{name}", name).into()
}

/// A text with one number in it.
pub fn count(text: Text, count: usize) -> SharedString {
    t(text).replace("{count}", &count.to_string()).into()
}

pub fn seconds(message: Message, seconds: u64) -> SharedString {
    message
        .format(texts().0, &[("seconds", Arg::Count(seconds))])
        .into()
}

pub fn copied(label: &str) -> SharedString {
    Message::ClipboardCopied
        .format(texts().0, &[("label", Arg::Text(label))])
        .into()
}

/// What the user calls a field, by the part of its id before the slash.
pub fn field_label(id: &str) -> SharedString {
    let name = id.split('/').next().unwrap_or(id);
    match name {
        "totp" => m(Message::TotpCode),
        "passkey" => m(Message::ItemTypePasskey),
        "custom" => m(Message::ItemTypeCustomField),
        _ => {
            let text = texts().1.get(&format!("field.{name}"));
            text.cloned().unwrap_or_else(|| name.to_owned().into())
        }
    }
}

/// The same in a form, where the user enters the key and not the code.
pub fn input_label(id: &str) -> SharedString {
    let text = texts().1.get(&format!("field.{id}"));
    text.cloned().unwrap_or_else(|| id.to_owned().into())
}

/// What the user can do about an error.
pub fn error_text(error: ServiceError) -> SharedString {
    match error {
        ServiceError::InvalidServer => t(Text::SetupInvalidServer),
        ServiceError::InsecureServer => t(Text::SetupInsecureServer),
        ServiceError::AuthenticationFailed => m(Message::UnlockWrongPassword),
        ServiceError::TooManyAttempts { .. } => t(Text::AccountTooMany),
        ServiceError::SignInNeeded => m(Message::ErrorSessionExpired),
        ServiceError::SignedOut => t(Text::AccountSignedOut),
        ServiceError::WeakPassword => t(Text::AccountWeak),
        ServiceError::AccountExists => t(Text::AccountExists),
        ServiceError::RegistrationClosed => t(Text::AccountClosed),
        ServiceError::Offline => m(Message::ErrorOffline),
        ServiceError::VaultLocked => m(Message::ErrorVaultLocked),
        ServiceError::NotFound => t(Text::ItemNotFound),
        ServiceError::Damaged => m(Message::ErrorDecryptionFailed),
        ServiceError::AlreadyRunning => t(Text::AppRunning),
        ServiceError::NotRecognized => t(Text::BiometricsNotRecognized),
        ServiceError::NoBiometrics => t(Text::BiometricsUnavailable),
        ServiceError::PasswordNeeded => t(Text::BiometricsAgain),
        ServiceError::ConfirmationNeeded
        | ServiceError::Cancelled
        | ServiceError::Server
        | ServiceError::Storage
        | ServiceError::Stopped => t(Text::AppFailed),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn every_language_says_everything() {
        let arguments = |text: &str| {
            let names = text.split('{').skip(1);
            let names = names.filter_map(|it| it.split_once('}'));
            names.map(|it| it.0.to_owned()).collect::<BTreeSet<_>>()
        };
        let english = catalog(Locale::En);
        for text in Text::ALL {
            assert!(english.contains_key(text.key()), "{}", text.key());
        }
        for tag in "es de fr pt it nl pl ru ja zh ko tr".split(' ') {
            let other = catalog(Locale::from_tag(tag).unwrap());
            assert_eq!(other.len(), english.len(), "{tag}");
            for (key, text) in &english {
                assert_eq!(arguments(&other[key]), arguments(text), "{tag} {key}");
            }
        }
    }
}
