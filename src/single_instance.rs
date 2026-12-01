use anyhow::{anyhow, Result};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, SetEvent, WaitForSingleObject,
};

const MUTEX_NAME: &str = "Local\\LocalPrinterService-19528-Mutex";
const WAKE_EVENT_NAME: &str = "Local\\LocalPrinterService-19528-Wake";
const EXIT_EVENT_NAME: &str = "Local\\LocalPrinterService-19528-Exit";

pub enum InstanceResult {
    Primary(SingleInstance),
    AlreadyRunning(SingleInstance),
}

pub struct SingleInstance {
    mutex: HANDLE,
    wake_event: HANDLE,
    exit_event: HANDLE,
}

unsafe impl Send for SingleInstance {}
unsafe impl Sync for SingleInstance {}

impl SingleInstance {
    pub fn acquire() -> Result<InstanceResult> {
        let mutex_name = to_wide(MUTEX_NAME);
        let mutex = unsafe { CreateMutexW(std::ptr::null(), 0, mutex_name.as_ptr()) };
        if mutex == 0 {
            return Err(anyhow!("创建单实例互斥量失败，错误码 {}", unsafe {
                GetLastError()
            }));
        }
        let already_running = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;

        let event_name = to_wide(WAKE_EVENT_NAME);
        let wake_event = unsafe { CreateEventW(std::ptr::null(), 0, 0, event_name.as_ptr()) };
        if wake_event == 0 {
            unsafe {
                CloseHandle(mutex);
            }
            return Err(anyhow!("创建窗口唤醒事件失败，错误码 {}", unsafe {
                GetLastError()
            }));
        }

        let exit_event_name = to_wide(EXIT_EVENT_NAME);
        let exit_event = unsafe { CreateEventW(std::ptr::null(), 0, 0, exit_event_name.as_ptr()) };
        if exit_event == 0 {
            unsafe {
                CloseHandle(wake_event);
                CloseHandle(mutex);
            }
            return Err(anyhow!("创建退出事件失败，错误码 {}", unsafe {
                GetLastError()
            }));
        }

        if already_running {
            Ok(InstanceResult::AlreadyRunning(Self {
                mutex,
                wake_event,
                exit_event,
            }))
        } else {
            Ok(InstanceResult::Primary(Self {
                mutex,
                wake_event,
                exit_event,
            }))
        }
    }

    pub fn request_wake(&self) {
        unsafe {
            SetEvent(self.wake_event);
        }
    }

    pub fn request_exit(&self) {
        unsafe {
            SetEvent(self.exit_event);
        }
    }

    pub fn wait_for_wake_request(&self) -> bool {
        unsafe { WaitForSingleObject(self.wake_event, u32::MAX) == WAIT_OBJECT_0 }
    }

    pub fn wait_for_exit_request(&self) -> bool {
        unsafe { WaitForSingleObject(self.exit_event, u32::MAX) == WAIT_OBJECT_0 }
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        unsafe {
            if self.wake_event != 0 {
                CloseHandle(self.wake_event);
            }
            if self.exit_event != 0 {
                CloseHandle(self.exit_event);
            }
            if self.mutex != 0 {
                CloseHandle(self.mutex);
            }
        }
    }
}

fn to_wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}
