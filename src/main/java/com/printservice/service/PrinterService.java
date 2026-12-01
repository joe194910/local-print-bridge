package com.printservice.service;

import com.printservice.model.PrinterInfo;
import org.springframework.web.multipart.MultipartFile;

import java.util.List;

public interface PrinterService {
    /**
     * 获取所有打印机列表
     */
    List<PrinterInfo> getAllPrinters();

    /**
     * 根据打印机名称获取打印机信息
     */
    PrinterInfo getPrinterByName(String printerName);

    /**
     * 打印文件
     */
    boolean printFile(String printerName, MultipartFile file);
} 