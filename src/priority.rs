//! 自分のプロセスの優先度。

use windows::Win32::System::Threading::{
    ABOVE_NORMAL_PRIORITY_CLASS, GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
    ProcessPowerThrottling, SetPriorityClass, SetProcessInformation,
};

/// 優先度の引き上げと、省電力制御の解除。
///
/// 混んだ PC でも待たせずに検索するため、起動したときに 1 回呼ぶ。
pub fn favor_speed() -> windows::core::Result<()> {
    // SAFETY: 自分のプロセスの設定だけを変え、構造体は呼び出しの間有効である。
    unsafe {
        SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS)?;
        let full_speed = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: 0,
        };
        SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&raw const full_speed).cast(),
            size_of_val(&full_speed) as u32,
        )
    }
}
