//! Provisioning profiles of iOS device packages and macOS packages (`nsh
//! package --target ios|macos --profile`): on iOS one for the app and one
//! for each of its app extensions, each found by the bundle identifier it
//! covers, and the entitlements a bundle is signed with under its profile.

use std::{
    cell::Cell,
    path::{Path, PathBuf},
};

use anyhow::{Context, bail};

use crate::ui;

/// A provisioning profile (iOS `.mobileprovision`, macOS
/// `.provisionprofile`), read.
#[derive(Debug)]
pub(crate) struct Profile {
    /// The file, which a bundle carries as `embedded.mobileprovision` (iOS)
    /// or `Contents/embedded.provisionprofile` (macOS).
    pub(crate) path: PathBuf,
    /// Its `application-identifier` (`TEAMID.com.example.app`, or a
    /// wildcard such as `TEAMID.*`).
    app_id: String,
    /// The entitlements it grants.
    entitlements: plist::Dictionary,
    /// Whether it lists no devices and does not provision them all: an App
    /// Store profile, the only kind the App Store and the Mac App Store take.
    pub(crate) store: bool,
    /// The platforms it is for (`iOS`, `OSX`), as its `Platform` lists them.
    platforms: Vec<String>,
    /// Whether [`Profile::choose`] chose it for a bundle.
    used: Cell<bool>,
}

impl Profile {
    /// Reads the profile at `path`.
    pub(crate) fn read(path: &Path) -> anyhow::Result<Self> {
        let file = std::fs::read(path)
            .with_context(|| format!("cannot read provisioning profile {}", path.display()))?;
        let Some(content) = signed_content(&file) else {
            bail!("cannot read provisioning profile {}", path.display());
        };
        let profile = plist::Value::from_reader_xml(content.as_slice())?;
        let dictionary = profile.as_dictionary();
        let key = |key: &str| dictionary.and_then(|d| d.get(key));
        let devices = key("ProvisionedDevices").is_some()
            || key("ProvisionsAllDevices").and_then(|v| v.as_boolean()) == Some(true);
        let platforms = key("Platform")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_string().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let entitlements = key("Entitlements")
            .and_then(|v| v.as_dictionary())
            .cloned()
            .with_context(|| {
                format!(
                    "the provisioning profile {} has no entitlements",
                    path.display()
                )
            })?;
        let mut profile = Self::new(path.to_owned(), entitlements);
        profile.store = !devices;
        profile.platforms = platforms;
        Ok(profile)
    }

    fn new(path: PathBuf, entitlements: plist::Dictionary) -> Self {
        // iOS profiles name the app `application-identifier`, macOS ones
        // `com.apple.application-identifier`.
        let app_id = ["application-identifier", MACOS_APP_ID]
            .iter()
            .find_map(|key| entitlements.get(key).and_then(|v| v.as_string()))
            .unwrap_or_default()
            .to_owned();
        Profile {
            path,
            app_id,
            entitlements,
            store: false,
            platforms: Vec::new(),
            used: Cell::new(false),
        }
    }

    /// Whether it is for macOS (`Platform` lists `OSX`).
    pub(crate) fn is_macos(&self) -> bool {
        self.platforms.iter().any(|p| p == "OSX")
    }

    /// Whether it is for iOS (`Platform` lists `iOS`).
    pub(crate) fn is_ios(&self) -> bool {
        self.platforms.iter().any(|p| p == "iOS")
    }

    /// The profile of `profiles` for bundle id `id`: the one whose
    /// application identifier names it, else the narrowest wildcard that
    /// covers it (`TEAMID.com.example.*` before `TEAMID.*`). Two equally
    /// close profiles are an error, as is none; when `id` is an app
    /// extension's (`extension`), whose profile a command line with only the
    /// app's leaves out, the error says to pass it.
    pub(crate) fn choose<'p>(
        profiles: &'p [Profile],
        id: &str,
        extension: bool,
    ) -> anyhow::Result<&'p Profile> {
        // Exact before wildcard, then the longer pattern.
        let closeness = |profile: &Profile| {
            let pattern = profile.app_id.split_once('.').map_or("", |(_, p)| p);
            (!pattern.ends_with('*'), pattern.len())
        };
        let covering: Vec<&Profile> = profiles
            .iter()
            .filter(|p| profile_allows(&p.app_id, id))
            .collect();
        let Some(best) = covering.iter().map(|p| closeness(p)).max() else {
            return Err(match profiles {
                [profile] if extension => anyhow::anyhow!(
                    "the provisioning profile is for {}, not {id}: pass its profile with another --profile",
                    profile.app_id
                ),
                [profile] => anyhow::anyhow!(
                    "the provisioning profile is for {}, not {id}",
                    profile.app_id
                ),
                _ => anyhow::anyhow!(
                    "none of the provisioning profiles is for {id} (they are for {}): pass its profile with another --profile",
                    profiles
                        .iter()
                        .map(|p| p.app_id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            });
        };
        let mut closest = covering.into_iter().filter(|p| closeness(p) == best);
        let profile = closest.next().expect("the closest profile is one of them");
        if let Some(other) = closest.next() {
            bail!(
                "{} and {} are both provisioning profiles for {id}: pass one of them",
                profile.path.display(),
                other.path.display()
            );
        }
        profile.used.set(true);
        Ok(profile)
    }

    /// A profile for `app_id` granting only it, for tests elsewhere.
    #[cfg(test)]
    pub(crate) fn for_app_id(app_id: &str) -> Self {
        let mut entitlements = plist::Dictionary::new();
        entitlements.insert("application-identifier".into(), app_id.into());
        Self::new(format!("{app_id}.mobileprovision").into(), entitlements)
    }

    /// Whether it may sign bundle id `id`.
    pub(crate) fn allows(&self, id: &str) -> bool {
        profile_allows(&self.app_id, id)
    }

    /// The one bundle id it is for, unless it is a wildcard profile.
    pub(crate) fn explicit_id(&self) -> Option<&str> {
        self.app_id
            .split_once('.')
            .map(|(_, id)| id)
            .filter(|id| !id.contains('*'))
    }

    /// The entitlements bundle id `id` is signed with under this profile:
    /// those it grants, with the bundle's own (`requested`, `nsh.json`
    /// `section`) in place of its values, each checked against what it
    /// grants.
    pub(crate) fn entitlements(
        &self,
        id: &str,
        requested: plist::Dictionary,
        section: &str,
    ) -> anyhow::Result<plist::Value> {
        if !profile_allows(&self.app_id, id) {
            bail!("the provisioning profile is for {}, not {id}", self.app_id);
        }
        let mut entitlements = self.entitlements.clone();
        crate::apple::grant(&mut entitlements, requested, section)?;
        // A wildcard profile (`TEAMID.*`) signs the bundle as `TEAMID.<id>`,
        // as Xcode does: devices refuse a bundle signed with the wildcard
        // itself.
        entitlements.insert(
            "application-identifier".to_owned(),
            plist::Value::String(signed_app_id(&self.app_id, id)),
        );
        Ok(plist::Value::Dictionary(entitlements))
    }
}

impl Profile {
    /// The entitlements macOS app `id` is signed with under this profile:
    /// the app's own (`requested`, `nsh.json` `macos.entitlements`), the
    /// ones only a profile grants ([`crate::apple::needs_profile`]) checked
    /// against it, and the app's identity from it. Unlike on iOS, the rest
    /// of what the profile grants (its wildcard keychain groups) is left
    /// out, as Xcode does: the sandbox keys are the app's, not the
    /// profile's.
    pub(crate) fn macos_entitlements(
        &self,
        id: &str,
        requested: plist::Dictionary,
    ) -> anyhow::Result<plist::Dictionary> {
        if !profile_allows(&self.app_id, id) {
            bail!("the provisioning profile is for {}, not {id}", self.app_id);
        }
        let (checked, own): (plist::Dictionary, plist::Dictionary) = requested
            .into_iter()
            .partition(|(key, _)| crate::apple::needs_profile(key));
        let mut granted = self.entitlements.clone();
        crate::apple::grant(&mut granted, checked.clone(), "macos.entitlements")?;
        let mut entitlements = own;
        for key in checked.keys() {
            if let Some(value) = granted.get(key) {
                entitlements.insert(key.clone(), value.clone());
            }
        }
        entitlements.insert(
            MACOS_APP_ID.to_owned(),
            plist::Value::String(signed_app_id(&self.app_id, id)),
        );
        if let Some(team) = self.entitlements.get(TEAM_ID) {
            entitlements.insert(TEAM_ID.to_owned(), team.clone());
        }
        Ok(entitlements)
    }
}

/// A macOS profile's key for the app's identifier.
const MACOS_APP_ID: &str = "com.apple.application-identifier";
/// A macOS profile's key for the team's identifier.
const TEAM_ID: &str = "com.apple.developer.team-identifier";

/// The profiles [`Profile::choose`] chose for no bundle.
fn unused(profiles: &[Profile]) -> impl Iterator<Item = &Profile> {
    profiles.iter().filter(|p| !p.used.get())
}

/// Warns of each `--profile` the package signed no bundle with: a profile
/// meant for a bundle whose identifier it does not cover, or one too many.
pub(crate) fn warn_unused(profiles: &[Profile]) {
    for profile in unused(profiles) {
        ui::warn(format!(
            "--profile {} is for {}, which no bundle of the package is, so nothing is signed with it",
            profile.path.display(),
            profile.app_id
        ));
    }
}

/// The `application-identifier` a bundle with id `id` is signed with under
/// a profile's (`TEAMID.com.example.app` or a wildcard such as `TEAMID.*`),
/// which covers it.
fn signed_app_id(app_id: &str, id: &str) -> String {
    match app_id.split_once('.') {
        Some((team, pattern)) if pattern.ends_with('*') => format!("{team}.{id}"),
        _ => app_id.to_owned(),
    }
}

/// The content a provisioning profile signs (its plist): the `eContent` of
/// the CMS `SignedData` the file is (RFC 5652), or `None` when the file is
/// not one. Read here rather than with `security cms -D`, which imports the
/// signer's certificates into the default keychain as it decodes and fails
/// when that keychain is locked, as it often is outside a login session.
/// The signature is not checked: `codesign` and the stores check what is
/// signed with the profile.
fn signed_content(file: &[u8]) -> Option<Vec<u8>> {
    /// `id-signedData` (1.2.840.113549.1.7.2), DER-encoded.
    const SIGNED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02];
    const OID: u8 = 0x06;
    const SEQUENCE: u8 = 0x30;
    const EXPLICIT_0: u8 = 0xa0;
    // ContentInfo ::= SEQUENCE { contentType, [0] EXPLICIT content }
    let (SEQUENCE, content_info, _) = ber(file, 0)? else {
        return None;
    };
    let (OID, content_type, rest) = ber(content_info, 0)? else {
        return None;
    };
    if content_type != SIGNED_DATA {
        return None;
    }
    let (EXPLICIT_0, content, _) = ber(rest, 0)? else {
        return None;
    };
    // SignedData ::= SEQUENCE { version, digestAlgorithms,
    //   encapContentInfo, ... }
    let (SEQUENCE, signed_data, _) = ber(content, 0)? else {
        return None;
    };
    let (_, _, rest) = ber(signed_data, 0)?;
    let (_, _, rest) = ber(rest, 0)?;
    // EncapsulatedContentInfo ::= SEQUENCE { eContentType,
    //   [0] EXPLICIT eContent OCTET STRING OPTIONAL }
    let (SEQUENCE, encapsulated, _) = ber(rest, 0)? else {
        return None;
    };
    let (OID, _, rest) = ber(encapsulated, 0)? else {
        return None;
    };
    let (EXPLICIT_0, e_content, _) = ber(rest, 0)? else {
        return None;
    };
    let mut octets = Vec::new();
    octet_string(e_content, 0, &mut octets)?;
    Some(octets)
}

// An `eContent`'s tags: an encoder that streams (`openssl cms -stream`)
// writes the OCTET STRING constructed, in parts.
const OCTET_STRING: u8 = 0x04;
const OCTET_STRING_CONSTRUCTED: u8 = 0x24;
/// How many levels [`ber`] and [`octet_string`] go below the element they
/// start at; a CMS file nests no more than a few.
const BER_DEPTH: usize = 32;

/// Splits the BER element (X.690) at the start of `input` into its tag, its
/// contents and the bytes after it. Tags are single bytes, as every tag a
/// CMS `SignedData` uses is; lengths are definite or indefinite.
fn ber(input: &[u8], depth: usize) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = input.split_first()?;
    if tag & 0x1f == 0x1f || depth > BER_DEPTH {
        return None;
    }
    let (&first, rest) = rest.split_first()?;
    if first == 0x80 {
        // Indefinite: constructed contents up to an end-of-contents (two
        // zero bytes) after the last element inside it.
        if tag & 0x20 == 0 {
            return None;
        }
        let mut inside = rest;
        while !inside.starts_with(&[0, 0]) {
            inside = ber(inside, depth + 1)?.2;
        }
        let length = rest.len() - inside.len();
        return Some((tag, &rest[..length], &inside[2..]));
    }
    let (length, rest) = if first < 0x80 {
        (usize::from(first), rest)
    } else {
        let count = usize::from(first & 0x7f);
        if count > size_of::<usize>() || count > rest.len() {
            return None;
        }
        let (bytes, rest) = rest.split_at(count);
        let length = bytes
            .iter()
            .fold(0usize, |length, &byte| (length << 8) | usize::from(byte));
        (length, rest)
    };
    (length <= rest.len()).then(|| (tag, &rest[..length], &rest[length..]))
}

/// Appends the bytes of the OCTET STRING at the start of `input`, whole or
/// in parts, to `octets`.
fn octet_string(input: &[u8], depth: usize, octets: &mut Vec<u8>) -> Option<()> {
    match ber(input, depth)? {
        (OCTET_STRING, bytes, _) => octets.extend_from_slice(bytes),
        (OCTET_STRING_CONSTRUCTED, mut parts, _) => {
            while !parts.is_empty() {
                octet_string(parts, depth + 1, octets)?;
                parts = ber(parts, depth + 1)?.2;
            }
        }
        _ => return None,
    }
    Some(())
}

/// Whether a profile's `application-identifier` (`TEAMID.com.example.app`,
/// or a wildcard such as `TEAMID.*`) covers bundle id `id`.
fn profile_allows(app_id: &str, id: &str) -> bool {
    app_id
        .split_once('.')
        .map(|(_, pattern)| match pattern.strip_suffix('*') {
            Some(prefix) => id.starts_with(prefix),
            None => pattern == id,
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(file: &str, app_id: &str) -> Profile {
        let mut entitlements = plist::Dictionary::new();
        entitlements.insert("application-identifier".into(), app_id.into());
        entitlements.insert("aps-environment".into(), "production".into());
        Profile::new(file.into(), entitlements)
    }

    /// A Mac App Store profile as Apple writes one: the app's identity, the
    /// team's keychain groups, and the capabilities enabled for the id.
    fn macos_profile() -> Profile {
        let mut entitlements = plist::Dictionary::new();
        entitlements.insert(MACOS_APP_ID.into(), "TEAMID.ai.example.board".into());
        entitlements.insert(TEAM_ID.into(), "TEAMID".into());
        entitlements.insert(
            "keychain-access-groups".into(),
            plist::Value::Array(vec!["TEAMID.*".into()]),
        );
        entitlements.insert("com.apple.developer.associated-domains".into(), "*".into());
        let mut profile = Profile::new("board.provisionprofile".into(), entitlements);
        profile.store = true;
        profile.platforms = vec!["OSX".into()];
        profile
    }

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name)
    }

    /// Profiles signed as `openssl cms -sign -nodetach -binary` writes them:
    /// with definite lengths (`-outform DER`), and with indefinite lengths
    /// and the content in parts (`-stream`). Reading one needs no keychain.
    #[test]
    fn signed_profiles_are_read() {
        for name in [
            "profile-definite.mobileprovision",
            "profile-indefinite.mobileprovision",
        ] {
            let profile = Profile::read(&fixture(name)).unwrap();
            assert_eq!(profile.app_id, "ABCDE12345.com.example.app", "{name}");
            assert!(profile.is_ios() && !profile.store, "{name}");
        }
    }

    #[test]
    fn files_that_are_not_signed_profiles_are_errors() {
        for path in [
            fixture("missing.mobileprovision"),
            Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"),
        ] {
            assert_eq!(
                Profile::read(&path).unwrap_err().to_string(),
                format!("cannot read provisioning profile {}", path.display())
            );
        }
        for name in [
            "profile-definite.mobileprovision",
            "profile-indefinite.mobileprovision",
        ] {
            let file = std::fs::read(fixture(name)).unwrap();
            // Cut inside the signed content.
            assert!(signed_content(&file[..100]).is_none(), "{name}");
        }
        // A length past the end, and one wider than any file.
        assert!(ber(&[0x30, 0x88, 0, 0, 0, 0, 0, 0, 0x01, 0], 0).is_none());
        assert!(ber(&[0x30, 0x89, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0).is_none());
    }

    /// Elements nest at most [`BER_DEPTH`] levels below the outermost.
    #[test]
    fn nesting_is_bounded() {
        let indefinite = |levels| [[0x30, 0x80].repeat(levels), [0, 0].repeat(levels)].concat();
        assert!(ber(&indefinite(BER_DEPTH + 1), 0).is_some());
        assert!(ber(&indefinite(BER_DEPTH + 2), 0).is_none());
        // OCTET STRINGs in parts of definite length, the innermost empty.
        let parts = |levels: usize| {
            (0..levels).fold(vec![OCTET_STRING, 0], |inner, _| {
                [vec![OCTET_STRING_CONSTRUCTED, inner.len() as u8], inner].concat()
            })
        };
        assert!(octet_string(&parts(BER_DEPTH), 0, &mut Vec::new()).is_some());
        assert!(octet_string(&parts(BER_DEPTH + 1), 0, &mut Vec::new()).is_none());
    }

    /// A constructed OCTET STRING's parts, themselves whole, constructed or
    /// empty, are joined in order.
    #[test]
    fn octet_strings_in_parts_are_joined() {
        let mut octets = Vec::new();
        let parts = [
            0x24, 0x80, 0x04, 0x02, b'a', b'b', 0x24, 0x03, 0x04, 0x01, b'c', 0x04, 0x00, 0x00,
            0x00,
        ];
        assert_eq!(octet_string(&parts, 0, &mut octets), Some(()));
        assert_eq!(octets, b"abc");
        assert_eq!(octet_string(&[0x30, 0x00], 0, &mut Vec::new()), None);
    }

    #[test]
    fn macos_apps_are_signed_with_their_own_entitlements_and_the_profiles_identity() {
        let profile = macos_profile();
        assert!(profile.is_macos());
        assert!(!profile.is_ios());
        let mut requested = plist::Dictionary::new();
        requested.insert("com.apple.security.app-sandbox".into(), true.into());
        requested.insert(
            "com.apple.developer.associated-domains".into(),
            plist::Value::Array(vec!["applinks:example.com".into()]),
        );
        let signed = profile
            .macos_entitlements("ai.example.board", requested)
            .unwrap();
        assert_eq!(
            signed.get(MACOS_APP_ID).and_then(|v| v.as_string()),
            Some("TEAMID.ai.example.board")
        );
        assert_eq!(
            signed.get(TEAM_ID).and_then(|v| v.as_string()),
            Some("TEAMID")
        );
        assert_eq!(
            signed.get("com.apple.security.app-sandbox"),
            Some(&plist::Value::Boolean(true))
        );
        assert_eq!(
            signed.get("com.apple.developer.associated-domains"),
            Some(&plist::Value::Array(vec!["applinks:example.com".into()]))
        );
        assert!(!signed.contains_key("keychain-access-groups"));
    }

    #[test]
    fn macos_profiles_must_grant_what_only_a_profile_can() {
        let profile = macos_profile();
        let mut requested = plist::Dictionary::new();
        requested.insert("com.apple.developer.icloud-services".into(), "*".into());
        let error = profile
            .macos_entitlements("ai.example.board", requested)
            .unwrap_err();
        assert!(error.to_string().contains("does not grant the entitlement"));
        assert!(
            profile
                .macos_entitlements("ai.example.other", plist::Dictionary::new())
                .is_err()
        );
    }

    #[test]
    fn profiles_match_bundle_ids() {
        assert!(profile_allows(
            "ABCDE12345.com.example.app",
            "com.example.app"
        ));
        assert!(!profile_allows(
            "ABCDE12345.com.example.app",
            "com.example.other"
        ));
        assert!(profile_allows("ABCDE12345.*", "com.example.app"));
        assert!(profile_allows(
            "ABCDE12345.com.example.*",
            "com.example.app"
        ));
        assert!(!profile_allows("ABCDE12345.com.other.*", "com.example.app"));
        assert!(!profile_allows("", "com.example.app"));
    }

    #[test]
    fn wildcard_profiles_sign_the_bundle_id() {
        assert_eq!(
            signed_app_id("ABCDE12345.*", "com.example.app"),
            "ABCDE12345.com.example.app"
        );
        assert_eq!(
            signed_app_id("ABCDE12345.com.example.*", "com.example.app"),
            "ABCDE12345.com.example.app"
        );
        assert_eq!(
            signed_app_id("ABCDE12345.com.example.app", "com.example.app"),
            "ABCDE12345.com.example.app"
        );
    }

    /// The app and each extension take the profile that names them, else
    /// the narrowest wildcard covering them.
    #[test]
    fn each_bundle_takes_the_closest_profile() {
        let profiles = [
            profile("all.mobileprovision", "TEAM.*"),
            profile("app.mobileprovision", "TEAM.com.example.app"),
            profile("widget.mobileprovision", "TEAM.com.example.app.Widget"),
            profile("example.mobileprovision", "TEAM.com.example.*"),
        ];
        let chosen = |id| {
            Profile::choose(&profiles, id, id != "com.example.app")
                .unwrap()
                .path
                .to_string_lossy()
                .into_owned()
        };
        assert_eq!(chosen("com.example.app"), "app.mobileprovision");
        assert_eq!(chosen("com.example.app.Widget"), "widget.mobileprovision");
        assert_eq!(chosen("com.example.app.Service"), "example.mobileprovision");
        assert_eq!(chosen("org.other.app"), "all.mobileprovision");
        assert_eq!(unused(&profiles).count(), 0);
    }

    /// A profile no bundle took is left over, which packaging warns of.
    #[test]
    fn profiles_no_bundle_takes_are_left_over() {
        let profiles = [
            profile("app.mobileprovision", "TEAM.com.example.app"),
            profile("widget.mobileprovision", "TEAM.com.example.app.Widget"),
            profile("old.mobileprovision", "TEAM.com.example.app.Old"),
        ];
        Profile::choose(&profiles, "com.example.app.Widget", true).unwrap();
        Profile::choose(&profiles, "com.example.app", false).unwrap();
        let left: Vec<_> = unused(&profiles).map(|p| p.app_id.as_str()).collect();
        assert_eq!(left, ["TEAM.com.example.app.Old"]);
    }

    #[test]
    fn a_bundle_without_a_profile_or_with_two_is_an_error() {
        let one = [profile("app.mobileprovision", "TEAM.com.example.app")];
        // The app's error stays as it was; an extension's says what to do.
        assert_eq!(
            Profile::choose(&one, "com.other.app", false)
                .unwrap_err()
                .to_string(),
            "the provisioning profile is for TEAM.com.example.app, not com.other.app"
        );
        assert_eq!(
            Profile::choose(&one, "com.example.app.Widget", true)
                .unwrap_err()
                .to_string(),
            "the provisioning profile is for TEAM.com.example.app, not com.example.app.Widget: \
             pass its profile with another --profile"
        );
        let two = [
            profile("app.mobileprovision", "TEAM.com.example.app"),
            profile("other.mobileprovision", "TEAM.com.example.other"),
        ];
        let error = Profile::choose(&two, "com.example.app.Widget", true)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("none of the provisioning profiles is for com.example.app.Widget")
                && error.contains("TEAM.com.example.app, TEAM.com.example.other"),
            "{error}"
        );
        let same = [
            profile("dev.mobileprovision", "TEAM.com.example.app"),
            profile("dist.mobileprovision", "TEAM.com.example.app"),
        ];
        let error = Profile::choose(&same, "com.example.app", false)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("are both provisioning profiles for com.example.app"),
            "{error}"
        );
    }

    #[test]
    fn a_bundle_is_signed_as_its_own_id_with_its_own_entitlements() {
        let all = profile("all.mobileprovision", "TEAM.*");
        let entitlements = all
            .entitlements(
                "com.example.app.Widget",
                plist::Dictionary::new(),
                "ios.extensions[0].entitlements",
            )
            .unwrap();
        let entitlements = entitlements.as_dictionary().unwrap();
        assert_eq!(
            entitlements["application-identifier"],
            plist::Value::String("TEAM.com.example.app.Widget".into())
        );
        assert_eq!(
            entitlements["aps-environment"],
            plist::Value::String("production".into())
        );
        let mut requested = plist::Dictionary::new();
        requested.insert("com.apple.developer.healthkit".into(), true.into());
        let error = all
            .entitlements(
                "com.example.app.Widget",
                requested,
                "ios.extensions[0].entitlements",
            )
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("(nsh.json ios.extensions[0].entitlements)"),
            "{error}"
        );
    }
}
