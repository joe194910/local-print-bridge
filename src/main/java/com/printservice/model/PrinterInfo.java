package com.printservice.model;

import io.swagger.annotations.ApiModel;
import io.swagger.annotations.ApiModelProperty;
import lombok.Data;

@Data
@ApiModel(description = "打印机信息")
public class PrinterInfo {
    @ApiModelProperty("打印机名称")
    private String name;
    
    @ApiModelProperty("是否为默认打印机")
    private boolean isDefault;
    
    @ApiModelProperty("打印机状态")
    private String status;
    
    @ApiModelProperty("打印机位置")
    private String location;
    
    @ApiModelProperty("打印机型号")
    private String model;
    
    @ApiModelProperty("打印机制造商")
    private String manufacturer;
} 