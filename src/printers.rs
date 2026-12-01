use crate::model::PrinterInfo;
use anyhow::{anyhow, Result};
use std::collections::HashSet;
use std::ptr::null_mut;
use std::slice;
use windows_sys::Win32::Foundation::{GetLastError, ERROR_INSUFFICIENT_BUFFER};
use windows_sys::Win32::Graphics::Printing::{
    EnumPrintersW, GetDefaultPrinterW, PRINTER_ENUM_CONNECTIONS, PRINTER_ENUM_LOCAL,
    PRINTER_INFO_2W, PRINTER_STATUS_BUSY, PRINTER_STATUS_DOOR_OPEN, PRINTER_STATUS_ERROR,
    PRINTER_STATUS_INITIALIZING, PRINTER_STATUS_IO_ACTIVE, PRINTER_STATUS_MANUAL_FEED,
    PRINTER_STATUS_NOT_AVAILABLE, PRINTER_STATUS_NO_TONER, PRINTER_STATUS_OFFLINE,
    PRINTER_STATUS_OUTPUT_BIN_FULL, PRINTER_STATUS_OUT_OF_MEMORY, PRINTER_STATUS_PAGE_PUNT,
    PRINTER_STATUS_PAPER_JAM, PRINTER_STATUS_PAPER_OUT, PRINTER_STATUS_PAPER_PROBLEM,
    PRINTER_STATUS_PAUSED, PRINTER_STATUS_PENDING_DELETION, PRINTER_STATUS_POWER_SAVE,
    PRINTER_STATUS_PRINTING, PRINTER_STATUS_PROCESSING, PRINTER_STATUS_SERVER_UNKNOWN,
    PRINTER_STATUS_TONER_LOW, PRINTER_STATUS_USER_INTERVENTION, PRINTER_STATUS_WAITING,
    PRINTER_STATUS_WARMING_UP,
};

pub fn enumerate_printers() -> Result<Vec<PrinterInfo>> {
    let mut needed = 0u32;
    let mut returned = 0u32;
    let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;

    unsafe {
        EnumPrintersW(
            flags,
            null_mut(),
            2,
            null_mut(),
            0,
            &mut needed,
            &mut returned,
        );
    }

    if needed == 0 {
        return Ok(Vec::new());
    }

    let last_error = unsafe { GetLastError() };
    if last_error != ERROR_INSUFFICIENT_BUFFER {
        return Err(anyhow!(
            "枚举打印机所需缓冲区失败，Windows 错误码 {last_error}"
        ));
    }

    let mut buffer = vec![0u8; needed as usize];
    let ok = unsafe {
        EnumPrintersW(
            flags,
            null_mut(),
            2,
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            &mut needed,
            &mut returned,
        )
    };
    if ok == 0 {
        return Err(anyhow!("枚举 Windows 打印机失败，错误码 {}", unsafe {
            GetLastError()
        }));
    }

    let default_name = default_printer_name();
    let raw = unsafe {
        slice::from_raw_parts(buffer.as_ptr() as *const PRINTER_INFO_2W, returned as usize)
    };
    let mut seen = HashSet::new();
    let mut printers = Vec::with_capacity(raw.len());

    for item in raw {
        let name = unsafe { wide_ptr_to_string(item.pPrinterName) };
        if name.trim().is_empty() || !seen.insert(name.clone()) {
            continue;
        }
        let status_flags = item.Status;
        printers.push(PrinterInfo {
            is_default: default_name.as_deref() == Some(name.as_str()),
            status: status_label(status_flags).to_owned(),
            name,
            location: unsafe { wide_ptr_to_string(item.pLocation) },
            driver: unsafe { wide_ptr_to_string(item.pDriverName) },
            port: unsafe { wide_ptr_to_string(item.pPortName) },
            status_flags,
        });
    }

    printers.sort_by(|left, right| {
        right
            .is_default
            .cmp(&left.is_default)
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
            .then_with(|| left.name.cmp(&right.name))
    });
    Ok(printers)
}

pub fn find_printer_exact(name: &str) -> Result<PrinterInfo> {
    enumerate_printers()?
        .into_iter()
        .find(|printer| printer.name == name)
        .ok_or_else(|| anyhow!("指定打印机不存在"))
}

pub fn printer_is_unavailable(flags: u32) -> bool {
    flags
        & (PRINTER_STATUS_OFFLINE
            | PRINTER_STATUS_ERROR
            | PRINTER_STATUS_NOT_AVAILABLE
            | PRINTER_STATUS_USER_INTERVENTION
            | PRINTER_STATUS_PAPER_JAM
            | PRINTER_STATUS_PAPER_OUT)
        != 0
}

fn default_printer_name() -> Option<String> {
    let mut chars = 0u32;
    unsafe {
        GetDefaultPrinterW(null_mut(), &mut chars);
    }
    if chars == 0 {
        return None;
    }
    let mut buffer = vec![0u16; chars as usize];
    let ok = unsafe { GetDefaultPrinterW(buffer.as_mut_ptr(), &mut chars) };
    if ok == 0 {
        return None;
    }
    let length = buffer
        .iter()
        .position(|value| *value == 0)
        .unwrap_or(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..length]))
}

fn status_label(status: u32) -> &'static str {
    if status == 0 {
        return "就绪";
    }
    if status & PRINTER_STATUS_OFFLINE != 0 {
        "离线"
    } else if status & PRINTER_STATUS_ERROR != 0 {
        "错误"
    } else if status & PRINTER_STATUS_PAPER_JAM != 0 {
        "卡纸"
    } else if status & PRINTER_STATUS_PAPER_OUT != 0 {
        "缺纸"
    } else if status & PRINTER_STATUS_NO_TONER != 0 {
        "缺少墨粉"
    } else if status & PRINTER_STATUS_TONER_LOW != 0 {
        "墨粉不足"
    } else if status & PRINTER_STATUS_DOOR_OPEN != 0 {
        "机盖打开"
    } else if status & PRINTER_STATUS_PAUSED != 0 {
        "已暂停"
    } else if status & PRINTER_STATUS_PRINTING != 0 {
        "打印中"
    } else if status & PRINTER_STATUS_PROCESSING != 0 {
        "处理中"
    } else if status & PRINTER_STATUS_BUSY != 0 {
        "忙碌"
    } else if status & PRINTER_STATUS_WARMING_UP != 0 {
        "预热中"
    } else if status & PRINTER_STATUS_INITIALIZING != 0 {
        "初始化中"
    } else if status & PRINTER_STATUS_WAITING != 0 {
        "等待中"
    } else if status & PRINTER_STATUS_USER_INTERVENTION != 0 {
        "需要人工处理"
    } else if status & PRINTER_STATUS_OUTPUT_BIN_FULL != 0 {
        "出纸槽已满"
    } else if status & PRINTER_STATUS_MANUAL_FEED != 0 {
        "等待手动进纸"
    } else if status & PRINTER_STATUS_PAPER_PROBLEM != 0 {
        "纸张异常"
    } else if status & PRINTER_STATUS_IO_ACTIVE != 0 {
        "正在通信"
    } else if status & PRINTER_STATUS_OUT_OF_MEMORY != 0 {
        "内存不足"
    } else if status & PRINTER_STATUS_PAGE_PUNT != 0 {
        "页面无法打印"
    } else if status & PRINTER_STATUS_PENDING_DELETION != 0 {
        "等待删除"
    } else if status & PRINTER_STATUS_POWER_SAVE != 0 {
        "节能模式"
    } else if status & PRINTER_STATUS_SERVER_UNKNOWN != 0 {
        "打印服务器未知"
    } else {
        "状态未知"
    }
}

unsafe fn wide_ptr_to_string(pointer: *mut u16) -> String {
    if pointer.is_null() {
        return String::new();
    }
    let mut length = 0usize;
    while *pointer.add(length) != 0 {
        length += 1;
    }
    String::from_utf16_lossy(slice::from_raw_parts(pointer, length))
}
