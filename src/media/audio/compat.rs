//! Independent of WinRT MediaPlayer, its event delivery and command manager.
//! Resolve MFPlat at runtime so an edition without Media Feature Pack can
//! still start the app, log in and install an update.
use super::{ENDED, FAILED, Job, Output, Timeline};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use windows::Win32::{
    Foundation::{E_NOTIMPL, FreeLibrary, HMODULE},
    Media::MediaFoundation::{
        CLSID_MFMediaEngineClassFactory, IMFAttributes, IMFMediaEngine, IMFMediaEngineClassFactory,
        IMFMediaEngineNotify, IMFMediaEngineNotify_Impl, MF_MEDIA_ENGINE_AUDIOONLY,
        MF_MEDIA_ENGINE_CALLBACK, MF_MEDIA_ENGINE_EVENT, MF_MEDIA_ENGINE_EVENT_ENDED,
        MF_MEDIA_ENGINE_EVENT_ERROR, MF_MEDIA_ENGINE_READY_HAVE_CURRENT_DATA, MF_VERSION,
        MFSTARTUP_FULL,
    },
    System::{
        Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
        LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
    },
};
use windows_core::{BSTR, HRESULT, Result, s, w};

struct Library(HMODULE);
impl Drop for Library {
    fn drop(&mut self) {
        unsafe {
            let _ = FreeLibrary(self.0);
        }
    }
}

type Startup = unsafe extern "system" fn(u32, u32) -> HRESULT;
type Shutdown = unsafe extern "system" fn() -> HRESULT;
type CreateAttributes = unsafe extern "system" fn(*mut Option<IMFAttributes>, u32) -> HRESULT;

struct Platform {
    _module: Library,
    shutdown: Shutdown,
    attributes: CreateAttributes,
}

impl Platform {
    fn start() -> Result<Self> {
        // SAFETY: signatures match the Windows SDK exports. The module stays
        // loaded until after the final Shutdown on the same worker thread.
        unsafe {
            let module = Library(LoadLibraryExW(
                w!("mfplat.dll"),
                None,
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )?);
            let startup: Startup =
                std::mem::transmute(GetProcAddress(module.0, s!("MFStartup")).ok_or(E_NOTIMPL)?);
            let shutdown: Shutdown =
                std::mem::transmute(GetProcAddress(module.0, s!("MFShutdown")).ok_or(E_NOTIMPL)?);
            let attributes: CreateAttributes = std::mem::transmute(
                GetProcAddress(module.0, s!("MFCreateAttributes")).ok_or(E_NOTIMPL)?,
            );
            startup(MF_VERSION, MFSTARTUP_FULL).ok()?;
            Ok(Self {
                _module: module,
                shutdown,
                attributes,
            })
        }
    }
}

impl Drop for Platform {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.shutdown)();
        }
    }
}

#[windows_core::implement(IMFMediaEngineNotify)]
struct Notify(Arc<AtomicU8>);

impl IMFMediaEngineNotify_Impl for Notify_Impl {
    fn EventNotify(&self, event: u32, _: usize, _: u32) -> Result<()> {
        // Media Foundation can hold internal locks while delivering events.
        // Never call the engine or application from inside this callback.
        match MF_MEDIA_ENGINE_EVENT(event as i32) {
            MF_MEDIA_ENGINE_EVENT_ENDED => self.0.store(ENDED, Ordering::Release),
            MF_MEDIA_ENGINE_EVENT_ERROR => self.0.store(FAILED, Ordering::Release),
            _ => {}
        }
        Ok(())
    }
}

pub(super) struct MediaEngine {
    player: IMFMediaEngine,
    // Fields drop in declaration order. Release all COM refs before MFShutdown.
    _platform: Platform,
}

impl MediaEngine {
    pub fn open(job: &Job) -> Result<Self> {
        let platform = Platform::start().inspect_err(|_| {
            job.event.store(super::NO_MEDIA, Ordering::Release);
        })?;
        // SAFETY: called only on the dedicated MTA thread. The engine retains
        // the callback, which in turn only owns a per-track atomic flag.
        let player = unsafe {
            let mut attrs = None;
            (platform.attributes)(&mut attrs, 1).ok()?;
            let attrs = attrs.ok_or(E_NOTIMPL)?;
            let notify: IMFMediaEngineNotify = Notify(job.event.clone()).into();
            attrs.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify)?;
            let factory: IMFMediaEngineClassFactory =
                CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)?;
            factory.CreateInstance(MF_MEDIA_ENGINE_AUDIOONLY.0 as u32, &attrs)?
        };
        let output = Self {
            player,
            _platform: platform,
        };
        unsafe {
            output.player.SetVolume(0.)?;
            output.player.SetSource(&BSTR::from(job.url.as_str()))?;
        }
        Ok(output)
    }
}

impl Output for MediaEngine {
    fn snapshot(&self) -> Result<Timeline> {
        unsafe {
            let duration = self.player.GetDuration();
            let ready =
                self.player.GetReadyState() >= MF_MEDIA_ENGINE_READY_HAVE_CURRENT_DATA.0 as u16;
            let finite = duration.is_finite() && duration > 0.;
            Ok(Timeline {
                playing: ready && !self.player.IsPaused().as_bool(),
                duration: if finite { duration } else { 0. },
                position: self.player.GetCurrentTime().max(0.),
                can_seek: finite
                    && self
                        .player
                        .GetSeekable()
                        .is_ok_and(|ranges| ranges.GetLength() > 0),
                seeks: 0,
            })
        }
    }

    fn set_playing(&self, play: bool) -> Result<()> {
        unsafe {
            if play {
                self.player.Play()
            } else {
                self.player.Pause()
            }
        }
    }

    fn volume(&self, level: f64) -> Result<()> {
        unsafe { self.player.SetVolume(level) }
    }

    fn seek(&self, seconds: f64) -> Result<()> {
        unsafe { self.player.SetCurrentTime(seconds) }
    }
}

impl Drop for MediaEngine {
    fn drop(&mut self) {
        unsafe {
            let _ = self.player.Shutdown();
        }
    }
}
