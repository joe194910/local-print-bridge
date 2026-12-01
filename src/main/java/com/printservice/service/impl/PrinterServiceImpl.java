package com.printservice.service.impl;

import com.printservice.model.PrinterInfo;
import com.printservice.service.PrinterService;
import lombok.extern.slf4j.Slf4j;
import org.apache.commons.io.FileUtils;
import org.springframework.stereotype.Service;
import org.springframework.web.multipart.MultipartFile;

import javax.print.PrintService;
import javax.print.PrintServiceLookup;
import javax.print.attribute.Attribute;
import javax.print.attribute.AttributeSet;
import javax.print.attribute.standard.PrinterLocation;
import javax.print.attribute.standard.PrinterMakeAndModel;
import javax.print.attribute.standard.PrinterName;
import javax.print.attribute.standard.PrinterState;
import java.io.File;
import java.io.IOException;
import java.util.ArrayList;
import java.util.List;

@Slf4j
@Service
public class PrinterServiceImpl implements PrinterService {

    @Override
    public List<PrinterInfo> getAllPrinters() {
        List<PrinterInfo> printers = new ArrayList<>();
        PrintService defaultPrinter = PrintServiceLookup.lookupDefaultPrintService();
        PrintService[] printServices = PrintServiceLookup.lookupPrintServices(null, null);

        for (PrintService service : printServices) {
            PrinterInfo info = getPrinterInfo(service);
            info.setDefault(service.equals(defaultPrinter));
            printers.add(info);
        }

        return printers;
    }

    @Override
    public PrinterInfo getPrinterByName(String printerName) {
        PrintService[] printServices = PrintServiceLookup.lookupPrintServices(null, null);
        for (PrintService service : printServices) {
            if (service.getName().equalsIgnoreCase(printerName)) {
                return getPrinterInfo(service);
            }
        }
        return null;
    }

    @Override
    public boolean printFile(String printerName, MultipartFile file) {
        try {
            // 创建临时文件
            String originalFilename = file.getOriginalFilename();
            File tempFile = File.createTempFile("print_", "_" + originalFilename);
            FileUtils.copyInputStreamToFile(file.getInputStream(), tempFile);

            // 获取打印机
            PrintService printer = null;
            if (printerName != null && !printerName.isEmpty()) {
                PrintService[] printServices = PrintServiceLookup.lookupPrintServices(null, null);
                for (PrintService service : printServices) {
                    if (service.getName().equalsIgnoreCase(printerName)) {
                        printer = service;
                        break;
                    }
                }
            }

            if (printer == null) {
                printer = PrintServiceLookup.lookupDefaultPrintService();
            }

            if (printer == null) {
                log.error("No printer found");
                return false;
            }

            // 使用系统命令打印文件
            String command = String.format("cmd /c start /min /wait notepad /p \"%s\"", tempFile.getAbsolutePath());
            Process process = Runtime.getRuntime().exec(command);
            int result = process.waitFor();

            // 清理临时文件
            tempFile.delete();

            return result == 0;
        } catch (IOException | InterruptedException e) {
            log.error("Error printing file", e);
            return false;
        }
    }

    private PrinterInfo getPrinterInfo(PrintService service) {
        PrinterInfo info = new PrinterInfo();
        info.setName(service.getName());

        AttributeSet attributes = service.getAttributes();
        for (Attribute attribute : attributes.toArray()) {
            if (attribute instanceof PrinterLocation) {
                info.setLocation(attribute.toString());
            } else if (attribute instanceof PrinterMakeAndModel) {
                info.setModel(attribute.toString());
            } else if (attribute instanceof PrinterState) {
                info.setStatus(attribute.toString());
            }
        }

        // 设置制造商信息
        String model = info.getModel();
        if (model != null && !model.isEmpty()) {
            int index = model.indexOf(' ');
            if (index > 0) {
                info.setManufacturer(model.substring(0, index));
            }
        }

        return info;
    }
} 