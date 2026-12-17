//! Pool-free, order-independent part of [Banks](crate::Banks) initialization.
//!
//! Reading, parsing and validating (decoding) audio is by far the most expensive
//! part of loading [Manifest]s, and none of it depends on the game's
//! [CNamePool](red4ext_rs::types::CNamePool) nor on what other entries already registered.
//! It is therefore done here ahead of time, in parallel.
//!
//! Everything order-dependent (key uniqueness, conflicts, storage, and registering
//! [CName](red4ext_rs::types::CName)s in the pool) still happens sequentially afterwards,
//! in [Banks::new](crate::Banks::new), with the exact same sequence of checks:
//! each precomputed [AudioCheck] is only consumed at the very point where
//! audio used to be validated.

use std::{collections::HashMap, path::Path};

use audioware_manifest::{
    AnySceneDialog, AnyVoice, Audio, DialogLine, GenderBased, Jingle, Locale, Manifest, Mod,
    PlayerGender, Settings, UsableAudio, Usage,
    error::{CannotParseManifest, CannotReadManifest},
};
use either::Either;
use kira::sound::static_sound::StaticSoundData;
use rayon::iter::{IntoParallelIterator, ParallelIterator};
use snafu::ResultExt;

use crate::{
    Error,
    ensure::{
        ensure_manifest_no_duplicates, ensure_valid_audio_and_settings,
        ensure_valid_audio_with_settings_and_captions,
    },
};

/// Outcome of audio validation: decoded data is only kept for [Usage::InMemory].
pub type AudioCheck = Result<Option<StaticSoundData>, Error>;

/// Audio along with the outcome of its validation.
pub struct Checked {
    pub(crate) file: std::path::PathBuf,
    pub(crate) settings: Option<Settings>,
    pub(crate) check: AudioCheck,
}

/// [Sfx](audioware_manifest::Sfx) or [Music](audioware_manifest::Music).
pub struct PreparedUnique {
    pub(crate) usage: Usage,
    pub(crate) audio: Checked,
}

/// [Ono](audioware_manifest::Ono).
pub struct PreparedOno {
    pub(crate) usage: Usage,
    pub(crate) genders: Vec<(PlayerGender, Checked)>,
}

/// [Voice](audioware_manifest::Voice).
pub type PreparedVoice = Either<
    (
        Vec<(Locale, Checked)>,
        Usage,
        Option<HashMap<Locale, DialogLine>>,
    ),
    (
        Vec<(Locale, Vec<(PlayerGender, Checked)>)>,
        Usage,
        Option<HashMap<Locale, GenderBased<DialogLine>>>,
    ),
>;

/// [Jingle].
pub struct PreparedJingle {
    pub(crate) file: std::path::PathBuf,
    pub(crate) settings: Option<Settings>,
    pub(crate) check: Result<(), Error>,
}

/// [SceneDialogs](audioware_manifest::SceneDialogs).
pub type PreparedSceneDialogs =
    Either<(Vec<(Locale, Checked)>, Usage), (Vec<(Locale, Vec<(PlayerGender, Checked)>)>, Usage)>;

/// [Manifest] whose audio has already been validated.
#[derive(Default)]
pub struct PreparedManifest {
    pub(crate) sfx: Vec<(String, PreparedUnique)>,
    pub(crate) onos: Vec<(String, PreparedOno)>,
    pub(crate) voices: Vec<(String, PreparedVoice)>,
    pub(crate) music: Vec<(String, PreparedUnique)>,
    pub(crate) jingles: Vec<(String, PreparedJingle)>,
    pub(crate) scene_dialogs: Vec<(u64, PreparedSceneDialogs)>,
}

/// Read, parse and validate every manifest of every mod, in parallel.
///
/// Outcomes are returned in the same order as `mods` and their
/// [manifests paths](Mod::manifests_paths), so that committing them
/// sequentially behaves exactly as loading them one by one.
pub fn prepare_mods(mods: &[Mod]) -> Vec<(&Mod, Vec<Result<PreparedManifest, Error>>)> {
    mods.into_par_iter()
        .map(|m| {
            let manifests = m
                .manifests_paths()
                .into_par_iter()
                .map(|path| prepare_manifest(&path, m))
                .collect();
            (m, manifests)
        })
        .collect()
}

/// Read, parse and validate a single manifest.
pub fn prepare_manifest(path: &Path, m: &Mod) -> Result<PreparedManifest, Error> {
    let file = std::fs::read(path).context(CannotReadManifest {
        manifest: path.display().to_string(),
    })?;
    let manifest =
        serde_saphyr::from_slice::<Manifest>(file.as_slice()).context(CannotParseManifest {
            manifest: path.display().to_string(),
        })?;
    ensure_manifest_no_duplicates(&manifest)?;
    Ok(PreparedManifest {
        sfx: prepare_section(manifest.sfx, |v| {
            prepare_unique(v.into(), Usage::InMemory, m)
        }),
        onos: prepare_section(manifest.onos, |v| {
            let (usage, genders): (Usage, GenderBased<Audio>) = v.into();
            PreparedOno {
                usage,
                genders: check_genders(genders, m, usage),
            }
        }),
        voices: prepare_section(manifest.voices, |v| match AnyVoice::from(v) {
            Either::Left((aud, usage, subs)) => {
                Either::Left((check_locales(aud, |a| check(a, m, usage)), usage, subs))
            }
            Either::Right((aud, usage, subs)) => Either::Right((
                check_locales(aud, |g| check_genders(g, m, usage)),
                usage,
                subs,
            )),
        }),
        music: prepare_section(manifest.music, |v| {
            prepare_unique(v.into(), Usage::Streaming, m)
        }),
        jingles: prepare_section(manifest.jingles, |v: Jingle| {
            let Audio { file, settings } = (&v).into();
            let check = ensure_valid_audio_with_settings_and_captions(
                &file,
                m,
                Usage::Streaming,
                settings.as_ref(),
                v.captions(),
            )
            .map(|_| ());
            PreparedJingle {
                file,
                settings,
                check,
            }
        }),
        scene_dialogs: prepare_section(manifest.scene_dialogs, |v| match AnySceneDialog::from(v) {
            Either::Left((aud, usage)) => {
                Either::Left((check_locales(aud, |a| check(a, m, usage)), usage))
            }
            Either::Right((aud, usage)) => {
                Either::Right((check_locales(aud, |g| check_genders(g, m, usage)), usage))
            }
        }),
    })
}

fn prepare_section<K: Send, V: Send, P: Send>(
    section: Option<HashMap<K, V>>,
    prepare: impl Fn(V) -> P + Sync + Send,
) -> Vec<(K, P)> {
    section
        .map(|x| {
            x.into_iter()
                .collect::<Vec<_>>()
                .into_par_iter()
                .map(|(k, v)| (k, prepare(v)))
                .collect()
        })
        .unwrap_or_default()
}

fn prepare_unique(v: UsableAudio, default: Usage, m: &Mod) -> PreparedUnique {
    let UsableAudio { audio, usage } = v;
    let usage = usage.unwrap_or(default);
    PreparedUnique {
        usage,
        audio: check(audio, m, usage),
    }
}

fn check_locales<T: Send, P: Send>(
    aud: HashMap<Locale, T>,
    check: impl Fn(T) -> P + Sync + Send,
) -> Vec<(Locale, P)> {
    aud.into_iter()
        .collect::<Vec<_>>()
        .into_par_iter()
        .map(|(locale, x)| (locale, check(x)))
        .collect()
}

fn check_genders(
    genders: GenderBased<Audio>,
    m: &Mod,
    usage: Usage,
) -> Vec<(PlayerGender, Checked)> {
    genders
        .into_iter()
        .map(|(gender, audio)| (gender, check(audio, m, usage)))
        .collect()
}

/// Validate audio and its settings, and keep decoded data (sliced to its region, if any)
/// when meant to be stored [in-memory](Usage::InMemory).
fn check(Audio { file, settings }: Audio, m: &Mod, usage: Usage) -> Checked {
    let check =
        ensure_valid_audio_and_settings(&file, m, usage, settings.as_ref()).map(
            |data| match data {
                Either::Left(data) if usage == Usage::InMemory => {
                    Some(match settings.as_ref().and_then(|x| x.region.clone()) {
                        Some(region) => data.slice(region),
                        None => data,
                    })
                }
                _ => None,
            },
        );
    Checked {
        file,
        settings,
        check,
    }
}
