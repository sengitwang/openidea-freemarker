#![allow(dead_code)]
#[allow(unused_imports)]
use crate::*;

// ---- Parse caches ---------------------------------------------------------------
//
// Editing providers (completion, diagnostics, inlay hints, selection ranges,
// structure) each used to rescan the whole document. All of them now share one
// content-addressed cache so a keystroke scans the document once, not six times.
// The key is a 64-bit FNV-1a digest plus length, so stale text can never hit.

#[derive(Default)]
pub(crate) struct ScanCache {
    pub(crate) key: Option<(u64, usize)>,
    pub(crate) tags: Option<Arc<(Vec<Tag>, Vec<Range<usize>>)>>,
    pub(crate) interps: Option<Arc<Vec<Interp>>>,
    pub(crate) calls: Option<Arc<Vec<MacroCall>>>,
    pub(crate) structure: Option<Arc<(Vec<Symbol>, Vec<Fold>)>>,
    pub(crate) problems: Option<Arc<Vec<Problem>>>,
    pub(crate) refs: Option<Arc<Vec<TemplateRef>>>,
    pub(crate) imports: Option<Arc<Vec<(String, String)>>>,
}

/// Small LRU: diagnostics additionally parses up to 8 included templates, so
/// a single-slot cache would evict the document being edited on every call.
pub(crate) const CACHE_SLOTS: usize = 8;
pub(crate) static SCAN_CACHE: Mutex<Vec<ScanCache>> = Mutex::new(Vec::new());

pub(crate) fn text_key(text: &str) -> (u64, usize) {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in text.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    (h ^ (text.len() as u64).wrapping_mul(0x9e3779b97f4a7c15), text.len())
}

/// Return the front slot for `key`, moving it there if it exists or evicting
/// the oldest entry otherwise. Other cached fields of the same document are
/// preserved.
pub(crate) fn touch_slot(key: (u64, usize), guard: &mut Vec<ScanCache>) -> usize {
    if let Some(i) = guard.iter().position(|c| c.key == Some(key)) {
        let slot = guard.remove(i);
        guard.insert(0, slot);
    } else {
        if guard.len() >= CACHE_SLOTS {
            guard.pop();
        }
        guard.insert(0, ScanCache { key: Some(key), ..Default::default() });
    }
    0
}

macro_rules! cached {
    ($fn_name:ident, $field:ident, $ty:ty, $compute:expr) => {
        pub(crate) fn $fn_name(text: &str) -> Arc<$ty> {
            let key = text_key(text);
            {
                let mut guard = SCAN_CACHE.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(i) = guard.iter().position(|c| c.key == Some(key)) {
                    if let Some(v) = &guard[i].$field {
                        let v = Arc::clone(v);
                        let slot = guard.remove(i);
                        guard.insert(0, slot);
                        return v;
                    }
                }
            }
            // Compute outside the lock: the scan itself uses other cached! getters.
            let value = Arc::new(($compute)(text));
            let mut guard = SCAN_CACHE.lock().unwrap_or_else(|e| e.into_inner());
            let i = touch_slot(key, &mut guard);
            guard[i].$field = Some(Arc::clone(&value));
            value
        }
    };
}

cached!(cached_tags, tags, (Vec<Tag>, Vec<Range<usize>>), |t| scan_tags(clipped(t)));
cached!(cached_interps, interps, Vec<Interp>, |t| scan_interpolations(clipped(t)));
cached!(cached_structure, structure, (Vec<Symbol>, Vec<Fold>), |t| structure(clipped(t)));
cached!(cached_problems, problems, Vec<Problem>, |t| problems(clipped(t)));

pub(crate) fn cached_calls(text: &str, comments: &[Range<usize>]) -> Arc<Vec<MacroCall>> {
    let key = text_key(text);
    {
        let mut guard = SCAN_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = guard.iter().position(|c| c.key == Some(key)) {
            if let Some(v) = &guard[i].calls {
                let v = Arc::clone(v);
                let slot = guard.remove(i);
                guard.insert(0, slot);
                return v;
            }
        }
    }
    let value = Arc::new(macro_calls(clipped(text), comments));
    let mut guard = SCAN_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let i = touch_slot(key, &mut guard);
    guard[i].calls = Some(Arc::clone(&value));
    value
}
