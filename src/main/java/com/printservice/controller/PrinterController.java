package com.printservice.controller;

import com.printservice.model.PrinterInfo;
import com.printservice.service.PrinterService;
import io.swagger.annotations.Api;
import io.swagger.annotations.ApiOperation;
import io.swagger.annotations.ApiParam;
import lombok.RequiredArgsConstructor;
import org.springframework.http.ResponseEntity;
import org.springframework.web.bind.annotation.*;
import org.springframework.web.multipart.MultipartFile;

import java.util.List;

@Api(tags = "打印机服务接口")
@RestController
@RequestMapping("/printer")
@RequiredArgsConstructor
public class PrinterController {

    private final PrinterService printerService;

    @ApiOperation("获取所有打印机列表")
    @GetMapping("/list")
    public ResponseEntity<List<PrinterInfo>> getAllPrinters() {
        return ResponseEntity.ok(printerService.getAllPrinters());
    }

    @ApiOperation("获取指定打印机信息")
    @GetMapping("/info/{printerName}")
    public ResponseEntity<PrinterInfo> getPrinterInfo(
            @ApiParam(value = "打印机名称", required = true)
            @PathVariable String printerName) {
        PrinterInfo printer = printerService.getPrinterByName(printerName);
        return printer != null ? ResponseEntity.ok(printer) : ResponseEntity.notFound().build();
    }

    @ApiOperation("打印文件")
    @PostMapping("/print")
    public ResponseEntity<Boolean> printFile(
            @ApiParam(value = "打印机名称（可选，为空则使用默认打印机）")
            @RequestParam(required = false) String printerName,
            @ApiParam(value = "要打印的文件", required = true)
            @RequestParam("file") MultipartFile file) {
        boolean result = printerService.printFile(printerName, file);
        return ResponseEntity.ok(result);
    }
} 