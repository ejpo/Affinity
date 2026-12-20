//! Per-core CPU load through Performance Data Helper (PDH), the same
//! counters Task Manager's per-core graphs use. Needs no privileges.

use windows::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
};
use windows::core::{PCWSTR, w};

/// An open PDH query for every logical processor's utility. Rates need two
/// samples, so the first `sample` after opening returns nothing.
pub struct CoreLoad {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
    primed: bool,
}

// The handles are only used from whichever thread holds the CoreLoad; PDH
// allows a query to move between threads.
unsafe impl Send for CoreLoad {}

impl CoreLoad {
    pub fn open() -> Option<Self> {
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
                return None;
            }
            let mut counter = PDH_HCOUNTER::default();
            // "Utility" matches Task Manager (it accounts for boost clocks);
            // the default format caps it at 100.
            if PdhAddEnglishCounterW(query, w!(r"\Processor Information(*)\% Processor Utility"), 0, &mut counter) != 0 {
                PdhCloseQuery(query);
                return None;
            }
            Some(Self { query, counter, primed: false })
        }
    }

    /// Stop sampling (the window is hidden). The next `sample` primes again,
    /// so it doesn't report an average over the whole time hidden.
    pub fn pause(&mut self) {
        self.primed = false;
    }

    /// Load of each logical processor in this process's processor group, as
    /// 0.0 to 1.0, indexed like affinity mask bits. Empty on the first call
    /// or if the counters can't be read.
    pub fn sample(&mut self) -> Vec<f32> {
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return Vec::new();
            }
            if !self.primed {
                self.primed = true;
                return Vec::new();
            }
            let (mut bytes, mut count) = (0u32, 0u32);
            if PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, None) != PDH_MORE_DATA {
                return Vec::new();
            }
            // The buffer holds the items followed by their name strings.
            let item = std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            let mut buf: Vec<PDH_FMT_COUNTERVALUE_ITEM_W> = Vec::with_capacity((bytes as usize).div_ceil(item));
            if PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, Some(buf.as_mut_ptr())) != 0 {
                return Vec::new();
            }
            buf.set_len(count as usize);
            let group = current_group();
            let mut loads = Vec::new();
            for it in &buf {
                let Ok(name) = it.szName.to_string() else { continue };
                let Some(index) = core_index(&name, group) else { continue };
                if it.FmtValue.CStatus != 0 {
                    continue;
                }
                if loads.len() <= index {
                    loads.resize(index + 1, 0.0);
                }
                loads[index] = (it.FmtValue.Anonymous.doubleValue / 100.0).clamp(0.0, 1.0) as f32;
            }
            loads
        }
    }
}

impl Drop for CoreLoad {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}

/// The processor group this process runs in. Affinity masks only cover one
/// group, so only its cores are shown.
fn current_group() -> u16 {
    unsafe { windows::Win32::System::Threading::GetCurrentProcessorNumberEx() }.Group
}

/// Instance names are "group,index", plus totals such as "_Total" and
/// "0,_Total". Returns the index for a core in `group`.
fn core_index(name: &str, group: u16) -> Option<usize> {
    let (g, i) = name.split_once(',')?;
    if g.parse::<u16>().ok()? != group {
        return None;
    }
    let i: usize = i.parse().ok()?;
    (i < usize::BITS as usize).then_some(i)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_instance_names() {
        assert_eq!(core_index("0,14", 0), Some(14));
        assert_eq!(core_index("1,3", 1), Some(3));
        assert_eq!(core_index("1,3", 0), None);
        assert_eq!(core_index("_Total", 0), None);
        assert_eq!(core_index("0,_Total", 0), None);
        assert_eq!(core_index("0,64", 0), None);
    }

    #[test]
    fn reads_this_machine() {
        let mut load = CoreLoad::open().expect("PDH query opens");
        assert!(load.sample().is_empty(), "first sample only primes the counters");
        std::thread::sleep(std::time::Duration::from_millis(250));
        let cores = load.sample();
        let expected = crate::proc::system_mask().count_ones() as usize;
        assert!(cores.len() >= expected, "got {} cores, expected at least {expected}", cores.len());
        assert!(cores.iter().all(|l| (0.0..=1.0).contains(l)));
    }
}
