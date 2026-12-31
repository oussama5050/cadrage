use std::ffi::c_void;

use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::core::w;

/// Name of the processor of this computer, or `None` if Windows does not know it.
#[must_use]
pub fn processor() -> Option<String> {
    // Processors report at most 48 characters.
    let mut name = [0_u16; 128];
    let mut bytes = size_of_val(&name) as u32;
    // SAFETY: `bytes` is the size of the buffer, which outlives the call.
    let result = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0"),
            w!("ProcessorNameString"),
            RRF_RT_REG_SZ,
            None,
            Some(name.as_mut_ptr().cast::<c_void>()),
            Some(&raw mut bytes),
        )
    };
    if let Err(error) = result.ok() {
        tracing::warn!(%error, "the name of the processor is unknown");
        return None;
    }
    let end = name.iter().position(|unit| *unit == 0);
    let name = short_name(&String::from_utf16_lossy(
        &name[..end.unwrap_or(name.len())],
    ));
    (!name.is_empty()).then_some(name)
}

/// Leaves out what only makes the name longer: trademark signs, the speed and the core count.
fn short_name(full: &str) -> String {
    let plain = full.replace("(R)", " ").replace("(TM)", " ");
    let model = plain.split('@').next().unwrap_or_default();
    model
        .split_whitespace()
        .filter(|word| !matches!(*word, "CPU" | "Processor") && !word.ends_with("-Core"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_short_for_every_maker() {
        for (full, short) in [
            (
                "12th Gen Intel(R) Core(TM) i7-12700K",
                "12th Gen Intel Core i7-12700K",
            ),
            (
                "Intel(R) Core(TM) i7-8700K CPU @ 3.70GHz",
                "Intel Core i7-8700K",
            ),
            ("Intel(R) Core(TM) Ultra 7 265K", "Intel Core Ultra 7 265K"),
            (
                "AMD Ryzen 7 5800X 8-Core Processor             ",
                "AMD Ryzen 7 5800X",
            ),
            (
                "AMD Ryzen 5 5600G with Radeon Graphics",
                "AMD Ryzen 5 5600G with Radeon Graphics",
            ),
        ] {
            assert_eq!(short_name(full), short, "input {full:?}");
        }
    }

    #[test]
    fn this_computer_has_a_processor_name() {
        assert!(processor().is_some_and(|name| !name.contains("(R)")));
    }
}
