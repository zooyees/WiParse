# WiParse 1.2.8 接口参考

由 Release GUI、实际 MCP 工具定义和审阅过的字段表生成。详见[接入说明](README.md)和[错误处理](errors.md)。

GUI 使用 7878，Service 使用 7879 和独立 Bearer 认证。二者调用入口均为 POST /v1/invoke，正文为 {"method":"名称","params":{}}。只读限制按连接生效。示例是目录片段，可能省略运行时必需参数，不可直接执行。返回说明指成功信封中的 data。

## agent.tasks · 查看工程任务或回放事件

桌面 · wiparse_query

**输入**　limit 限制数量，回放携带 task_id 和 after_seq

**结果**　任务摘要或该任务后续事件

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "task_id": {
      "type": "string"
    },
    "limit": {
      "type": "integer",
      "examples": [
        32
      ]
    },
    "after_seq": {
      "type": "integer"
    }
  }
}
~~~

## automation.capabilities · 查询自动化服务能力

桌面 · 依赖服务 · wiparse_query

**输入**　无参数，直连服务使用 system.capabilities

**结果**　支持能力、协议和实验性限制

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## calc.apply · 应用工程计算参数

桌面 · wiparse_action

**输入**　card 与 fields，先用 calc.evaluate 核对

**结果**　更新后的计算卡回执

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

宿主说明

~~~text
{card:string,fields:object}; same schema as calc.evaluate, changes current calculator
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "card": {
      "type": "string"
    },
    "fields": {
      "type": "object"
    }
  },
  "required": [
    "card",
    "fields"
  ]
}
~~~

## calc.evaluate · 独立计算工程值

桌面 · wiparse_query

**输入**　card 与 fields，字段按计算卡定义

**结果**　本地计算结果，不代表物理测量

宿主说明

~~~text
{card:lc|bandpass|q|rc|crc|converter,fields:object}; use existing calculator engine; no UI mutation
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "card": {
      "type": "string"
    },
    "fields": {
      "type": "object"
    }
  },
  "required": [
    "card",
    "fields"
  ]
}
~~~

## calc.inspect · 检查工程计算卡

桌面 · wiparse_query · 可批量

**输入**　无参数

**结果**　卡片输入与当前有效结果

宿主说明

~~~text
{}; calculations are not physical measurements
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## capture.correlate_window · 对齐多源捕获窗口

服务专用 · MCP 不开放

**输入**　reference_clock_id、start_reference_s、end_reference_s、streams

**结果**　各流对齐结果及完整性，最多 32 流、65536 条记录

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "reference_clock_id": {
      "type": "string"
    },
    "start_reference_s": {
      "type": "number"
    },
    "end_reference_s": {
      "type": "number"
    },
    "streams": {
      "type": "array"
    }
  },
  "required": [
    "reference_clock_id",
    "start_reference_s",
    "end_reference_s",
    "streams"
  ]
}
~~~

## check.evaluate · 依据限值评估测量值

桌面 · 依赖服务 · wiparse_query

**输入**　measurement 和 limits，明确单位及证据质量

**结果**　判定和原因，不自行推定产品限值

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "measurement": {
      "type": "object"
    },
    "limits": {
      "type": "object"
    }
  },
  "required": [
    "measurement",
    "limits"
  ]
}
~~~

## convert.expr · 计算表达式

桌面 · wiparse_query

**输入**　expression、angle_mode

**结果**　计算结果，注意弧度和角度

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "expression": {
      "type": "string",
      "examples": [
        "0xFF+1"
      ]
    },
    "angle_mode": {
      "type": "string",
      "examples": [
        "radians"
      ]
    }
  },
  "required": [
    "expression"
  ]
}
~~~

## convert.radix · 转换整数进制

桌面 · wiparse_query · 可批量

**输入**　input 为文本，source_base、target_base 为进制

**结果**　value、source_base、target_base

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "input": {
      "type": "string",
      "examples": [
        "255"
      ]
    },
    "source_base": {
      "type": "integer",
      "examples": [
        10
      ]
    },
    "target_base": {
      "type": "integer",
      "examples": [
        16
      ]
    }
  },
  "required": [
    "input"
  ]
}
~~~

## data.extract · 按选择器提取并统计

桌面 · wiparse_query

**输入**　fields 为选择器数组。需展示时在有权限的会话传 retain_dataset=true

**结果**　统计、覆盖信息及保留时的 query_id

宿主说明

~~~text
{fields:[selector],header?:frameMarker,timestamp?:{selector:string,unit:s|ms|us|clock},skip_first_record?:bool,retain_dataset?:bool,units?:[string]}; scan all records of the currently loaded data-analysis text file locally. Blank header means one physical line per record. 1..8 selectors: key:VIN, csv:2, tsv:2, semi:2, pipe:2, ws:2, json:/sensors/0/v or re: with capture group 1. Returns per-field counts, missing, min/max/mean; no timestamp required. Inspect for candidate selectors first. For plotting request retain_dataset:true then data.present(query_id,expected_fields); x uses observed timestamps when specified, otherwise record number. skip_first_record excludes a known column header. units follow selector order.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "fields": {
      "type": "array"
    },
    "header": {
      "type": "string"
    },
    "timestamp": {
      "type": "object"
    },
    "skip_first_record": {
      "type": "boolean"
    },
    "retain_dataset": {
      "type": "boolean"
    },
    "units": {
      "type": "array"
    }
  },
  "required": [
    "fields"
  ]
}
~~~

## data.inspect · 查看数据字段和曲线

桌面 · wiparse_query · 可批量

**输入**　offset、limit，续页沿用 snapshot_id

**结果**　字段与快照元数据，来源改变时重新查询

宿主说明

~~~text
{offset?:0..4096,limit?:1..64,snapshot_id?:uuid}; published metadata only, not raw samples. For subsequent pages pass the first page snapshot_id and next_offset; on DATA.SNAPSHOT_CHANGED restart from offset 0.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "snapshot_id": {
      "type": "string"
    },
    "offset": {
      "type": "integer",
      "minimum": 0
    },
    "limit": {
      "type": "integer",
      "minimum": 1,
      "maximum": 64
    }
  }
}
~~~

## data.open · 在分析页加载本地文本

桌面 · wiparse_action

**输入**　仅传已授权文件 path

**结果**　保存 load_id，失败时原视图可能仍在

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

宿主说明

~~~text
{path}; open a user-approved local text file, then poll data.open.status with load_id
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "path": {
      "type": "string"
    }
  },
  "required": [
    "path"
  ],
  "additionalProperties": false
}
~~~

## data.open.status · 核对文本加载结果

桌面 · wiparse_query

**输入**　仅传 load_id

**结果**　核对 pending 和成功状态后再提取

宿主说明

~~~text
{load_id}; check pending before data.extract; an unsuccessful load retains the previous view
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "load_id": {}
  },
  "required": [
    "load_id"
  ],
  "additionalProperties": false
}
~~~

## data.present · 将提取结果展示到分析页

桌面 · wiparse_action

**输入**　query_id 取自保留的数据集，可传 expected_fields

**结果**　核对 series 和实际字段、单位，目标忙时先等加载完成

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

宿主说明

~~~text
{query_id:hostUUID,expected_fields?:[names]}; pass the field names the user asked to see, including fields absent from the extraction. The receipt lists actual curves, sample counts and missing fields. Import retained data.extract file dataset or completed local log timeline with retain_dataset:true; actual points stay local; no model-provided points or paths; opens data analysis. Requires complete retained data. During live collection or file loading the result opens in a separate plot while the source continues.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "query_id": {
      "type": "string"
    },
    "expected_fields": {
      "type": "array"
    }
  },
  "required": [
    "query_id"
  ]
}
~~~

## data.statistics · 启动全范围曲线统计

桌面 · wiparse_query

**输入**　无参数

**结果**　若 pending 则保存 cursor，完成后取得各曲线统计

宿主说明

~~~text
{}; local full-range statistics, no raw samples uploaded
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## data.statistics.next · 推进统计分片

桌面 · wiparse_query

**输入**　只传上一片 cursor

**结果**　pending 和下一片游标或统计结果，同一游标不得并发消费

宿主说明

~~~text
{cursor}; advance an in-memory analysis slice until pending=false
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "cursor": {
      "type": "string"
    }
  },
  "required": [
    "cursor"
  ],
  "additionalProperties": false
}
~~~

## device.capabilities · 查询服务可用设备

桌面 · 依赖服务 · wiparse_query

**输入**　无参数，会枚举端口

**结果**　devices 与 verified 状态，枚举不等于验证通过

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## device.lease.acquire · 申请资源租约

桌面 · 依赖服务 · wiparse_action

**输入**　resource、ttl_s 1–3600

**结果**　保存 lease_token、session_epoch 和有效期，禁止外发令牌

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "resource": {
      "type": "string",
      "examples": [
        "COM3"
      ]
    },
    "ttl_s": {
      "type": "integer",
      "examples": [
        60
      ],
      "minimum": 1,
      "maximum": 3600
    }
  },
  "required": [
    "resource"
  ]
}
~~~

## device.lease.release · 释放当前租约

桌面 · 依赖服务 · wiparse_action

**输入**　resource、lease_token、session_epoch，需先停止采集

**结果**　released，活跃资源不能提前释放

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "resource": {
      "type": "string"
    },
    "lease_token": {
      "type": "string"
    },
    "session_epoch": {
      "type": "string"
    }
  },
  "required": [
    "resource",
    "lease_token",
    "session_epoch"
  ]
}
~~~

## events.page · 读取有限事件页

桌面 · wiparse_query · 可批量

**输入**　since_seq、limit 1–128，续页带 epoch

**结果**　检查 gap 和 oversized_sequences，使用 next_seq 续读，代次变化需重新同步。历史最多 512 条或 8 MiB

宿主说明

~~~text
limit 1..128; continue with epoch and since_seq=next_seq; gap indicates missing history
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "since_seq": {
      "type": "integer",
      "examples": [
        0
      ]
    },
    "limit": {
      "type": "integer",
      "minimum": 1,
      "maximum": 128,
      "examples": [
        32
      ]
    },
    "epoch": {
      "type": "string"
    }
  }
}
~~~

## instrument.capture · 获取仪器截图

桌面 · wiparse_action

**输入**　device_id 绑定目标会话

**结果**　采集作业回执，完成后核对截图归属

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "device_id": {
      "type": "integer",
      "examples": [
        1
      ]
    }
  },
  "required": [
    "device_id"
  ]
}
~~~

## instrument.command · 提交仪器指令

桌面 · wiparse_action

**输入**　device_id 和 command 对象，先确认型号与控制授权

**结果**　命令回执，用同一回执的 job_session、job_id 追踪

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "device_id": {
      "type": "integer",
      "examples": [
        1,
        2,
        3
      ]
    },
    "command": {
      "examples": [
        {
          "RawQuery": "*IDN?"
        },
        "ProbeStatus",
        "ProbeRegs",
        "ProbeErase",
        "BridgeInfo",
        "DongleInfo",
        "DongleI2cScan",
        {
          "ProbeFlash": {
            "path": "firmware.hex",
            "verify": true
          }
        },
        {
          "ProbeMemRead": {
            "address": "08000000",
            "len": 64
          }
        },
        {
          "ProbeSpeed": {
            "khz": 4000
          }
        },
        {
          "ProbeRttStart": {
            "up_channel": 0
          }
        },
        {
          "BridgeSpi": {
            "clock_hz": 1000000,
            "mode": 0,
            "read_len": 4,
            "write_hex": "9F"
          }
        },
        {
          "BridgeI2c": {
            "addr": "50",
            "read_len": 2,
            "write_hex": "00"
          }
        }
      ]
    }
  },
  "required": [
    "device_id",
    "command"
  ]
}
~~~

## instrument.connect · 建立仪器会话

桌面 · wiparse_action

**输入**　resource 为实际地址，kind 须符合识别类型

**结果**　连接回执，再取设备清单核实身份

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "resource": {
      "type": "string",
      "examples": [
        "TCPIP0::..."
      ]
    },
    "kind": {
      "type": "string",
      "examples": [
        "oscilloscope"
      ]
    }
  },
  "required": [
    "resource"
  ]
}
~~~

## instrument.connect_all · 尝试连接发现的仪器

桌面 · wiparse_action

**输入**　仅在目标集合明确且已授权时使用

**结果**　批量连接回执，逐台核对

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## instrument.disconnect · 断开指定仪器

桌面 · wiparse_action

**输入**　device_id 取自当前会话

**结果**　断开回执，检查在途任务

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "device_id": {
      "type": "integer",
      "examples": [
        1
      ]
    }
  },
  "required": [
    "device_id"
  ]
}
~~~

## instrument.job.get · 追踪仪表命令

桌面 · wiparse_query · 可批量

**输入**　job_id 为整数，MCP 必须同时传同一回执的 job_session

**结果**　核对 state 和内层 ok，跨会话结果按未知处理

宿主说明

~~~text
Use job_id and job_session from same command receipt
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "job_id": {
      "type": "integer",
      "examples": [
        1
      ]
    },
    "job_session": {
      "type": "string"
    }
  },
  "required": [
    "job_id"
  ]
}
~~~

## instrument.list · 列出仪器

桌面 · wiparse_query · 可批量

**输入**　无参数

**结果**　发现与连接信息，核对地址及身份

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## instrument.measure · 请求仪器单次测量

桌面 · wiparse_action

**输入**　device_id 取自当前会话

**结果**　测量作业回执，稍后核对读数和单位

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "device_id": {
      "type": "integer",
      "examples": [
        1
      ]
    }
  },
  "required": [
    "device_id"
  ]
}
~~~

## instrument.overview · 查看会话和读数

桌面 · wiparse_query · 可批量

**输入**　无参数

**结果**　设备摘要，区分模拟、期望和已确认状态

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## instrument.scan · 发起仪器发现

桌面 · wiparse_action

**输入**　确认允许探测后调用

**结果**　发现状态，后续通过 instrument.list 查看

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## instrument.waveform · 预览指定通道波形

桌面 · wiparse_action

**输入**　device_id、channel、points 正整数，默认 1000，上限 10000

**结果**　accepted 表示受理，events.page 查看 original_points、returned_points 与 downsampled。完整波形用 instrument.waveform_source

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "device_id": {
      "type": "integer",
      "examples": [
        1
      ]
    },
    "channel": {
      "type": "integer",
      "examples": [
        1
      ]
    },
    "points": {
      "type": "integer",
      "examples": [
        1000
      ],
      "minimum": 1,
      "default": 1000,
      "description": "预览上限，超过 10000 按 10000 处理"
    }
  },
  "required": [
    "device_id"
  ]
}
~~~

## instrument.waveform_source · 读取示波器源文件

桌面 · wiparse_action

**输入**　device_id、dir、filename，建议 overwrite=false

**结果**　核对作业结果及实际保存路径

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "device_id": {
      "type": "integer",
      "examples": [
        1
      ]
    },
    "dir": {
      "type": "string",
      "examples": [
        "D:/isf"
      ]
    },
    "filename": {
      "type": "string",
      "examples": [
        "wave.isf"
      ]
    },
    "overwrite": {
      "type": "boolean",
      "examples": [
        false
      ]
    }
  },
  "required": [
    "device_id"
  ]
}
~~~

## job.cancel · 取消服务作业

桌面 · 依赖服务 · wiparse_action

**输入**　job_id，先确认归属

**结果**　cancel_requested 和状态，请继续查询

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "job_id": {
      "type": "string",
      "examples": [
        "uuid"
      ]
    }
  },
  "required": [
    "job_id"
  ]
}
~~~

## job.get · 追踪服务作业

桌面 · 依赖服务 · wiparse_query

**输入**　job_id 为服务返回的字符串

**结果**　作业状态、结果或错误，核对终态

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "job_id": {
      "type": "string",
      "examples": [
        "uuid"
      ]
    }
  },
  "required": [
    "job_id"
  ]
}
~~~

## job.list · 分页列举独立服务作业

服务专用 · MCP 不开放

**输入**　after 为上次的 next，limit 1–200，默认 50

**结果**　按作业标识排序的 jobs 和 next

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "after": {
      "type": "string"
    },
    "limit": {
      "type": "integer",
      "minimum": 1,
      "maximum": 200
    }
  }
}
~~~

## log.analyze · 按规则扫描本地日志

桌面 · wiparse_query

**输入**　使用 log.files 的 source_ids，可按关键词、正则和时间线筛选

**结果**　统计、证据和覆盖标记，complete 为假时不得声称全量

宿主说明

~~~text
{source_ids?:[id],contains?:[literal],exclude?:[literal],require_all?:false,case_sensitive?:false,pattern?:RustRegex,first_line?:1,last_line?:number,context?:0,samples?:4,group?:true,numeric?:[{name,pattern,min?,max?}],cursor?:hostToken}; user-selected serial AI scope; cursor alone; cumulative coverage, never sum continued results
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "contains": {
      "type": "array"
    },
    "exclude": {
      "type": "array"
    },
    "source_ids": {
      "type": "array"
    },
    "require_all": {
      "type": "boolean"
    },
    "case_sensitive": {
      "type": "boolean"
    },
    "pattern": {
      "type": "string"
    }
  }
}
~~~

## log.brief · 汇总串口日志

桌面 · wiparse_query · 可批量

**输入**　since_row 为起点，可选 detail

**结果**　增量摘要，不能作为完整日志

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "since_row": {
      "type": "integer",
      "examples": [
        0
      ]
    },
    "detail": {
      "type": "string"
    }
  }
}
~~~

## log.files · 列出当前允许分析的日志

桌面 · wiparse_query

**输入**　offset、limit，遵循串口 AI 已选范围

**结果**　来源 ID 与覆盖信息，无需传文件路径

宿主说明

~~~text
{offset?:0,limit?:16}; current user-selected serial AI scope (current/range/selection/library); opaque IDs only
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "offset": {
      "type": "integer",
      "minimum": 0
    },
    "limit": {
      "type": "integer"
    }
  }
}
~~~

## log.lines.get · 按物理行读取日志

桌面 · wiparse_query · 可批量

**输入**　tab_id 或 port，from_row 从 0 开始，可带 view_id

**结果**　按 next_row 继续，核对 dropped、truncated

宿主说明

~~~text
tab_id or port, optional view_id, zero-based from_row; resume next_row; check dropped and truncated
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "from_row": {
      "type": "integer",
      "examples": [
        0
      ]
    },
    "limit": {
      "type": "integer",
      "examples": [
        100
      ]
    },
    "view_id": {
      "type": "integer"
    },
    "port": {
      "type": "string",
      "examples": [
        "COM3"
      ]
    }
  }
}
~~~

## log.tabs.list · 枚举日志标签

桌面 · wiparse_query · 可批量

**输入**　无参数

**结果**　可选的标签及标识

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## parse.file · 按页解析文本文件

桌面 · wiparse_action

**输入**　path、offset、limit，选择已授权文件

**结果**　lines_read 和解析页，沿 next_offset 继续，坏行保留物理行号

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "path": {
      "type": "string",
      "examples": [
        "log.txt"
      ]
    },
    "limit": {
      "type": "integer",
      "examples": [
        500
      ]
    },
    "offset": {
      "type": "integer",
      "minimum": 0
    }
  },
  "required": [
    "path"
  ]
}
~~~

## parse.line · 解析一行 Qi 文本

桌面 · wiparse_query · 可批量

**输入**　text 为物理行

**结果**　解析结果，空值需检查原始行

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "text": {
      "type": "string",
      "examples": [
        "..."
      ]
    }
  },
  "required": [
    "text"
  ]
}
~~~

## parse.metrics · 解析一行指标数据

桌面 · wiparse_query · 可批量

**输入**　text 为指标帧

**结果**　指标字段或解析结果

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "text": {
      "type": "string",
      "examples": [
        "AA55:...:EDED"
      ]
    }
  },
  "required": [
    "text"
  ]
}
~~~

## protocol.decode · 提交离线协议解码

桌面 · 依赖服务 · wiparse_action

**输入**　command_id、path、sha256、kind、channels、quality，按协议给阈值与预算

**结果**　解码作业回执，检查窗口、截断和数据质量

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "command_id": {
      "type": "string"
    },
    "path": {
      "type": "string"
    },
    "sha256": {
      "type": "string"
    },
    "deadline_ms": {
      "type": "integer"
    },
    "kind": {
      "type": "string"
    },
    "channels": {},
    "threshold_v": {
      "type": "number"
    },
    "baud": {
      "type": "number"
    },
    "scp_ui_us": {
      "type": "number"
    },
    "window": {
      "type": "object"
    },
    "quality": {
      "type": "object"
    },
    "byte_budget": {
      "type": "integer"
    }
  },
  "required": [
    "command_id",
    "path",
    "sha256",
    "kind"
  ]
}
~~~

## report.inspect · 枚举当前工程报告

桌面 · wiparse_query

**输入**　offset、limit 1–20

**结果**　索引页及关联的运行身份，未绑定时不可推定为本轮

宿主说明

~~~text
{offset?:0,limit?:10}; current project; limit 1..20. Each report may contain run_provenance.host_run_id only if the runner manifest explicitly lists that report. Null means no established association; paginate all reports when searching for a specific run.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "offset": {
      "type": "integer",
      "minimum": 0
    },
    "limit": {
      "type": "integer",
      "minimum": 1,
      "maximum": 20
    }
  }
}
~~~

## report.read · 分页读取报告

桌面 · wiparse_query

**输入**　按 report_id 读取，续页使用宿主返回的游标

**结果**　正文片段、覆盖状态或表格扫描结果

宿主说明

~~~text
{report_id?:actualIndexedIDOrCreatedUUID,scan?:{column:exactHeader,subtract_column?:sameUnitHeader,where?:{column:stageHeader,equals:exactStage},unit?:sourceUnit,min?:inclusive,max?:inclusive,delimiter?:commaOrTabOrSemicolon,max_rows?:optionalSegmentSize,cursor?:scanContinuation},attachment?:linkedDataFilename,cursor?:next_cursor,start_line?:1,start_byte?:0,limit?:80}; selected text report or report.inspect indexed ID, limit 1..200; actual source/line evidence, next_line + next_byte (pass as start_byte), line_complete and encoding flags; long lines are lossless fragments; use next_cursor for direct continuation on the same attachment, without start_line or start_byte. PNG and JPEG return local OCR text and pixel dimensions; raw waveform values require calibrated samples.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "report_id": {
      "type": "string"
    },
    "cursor": {
      "type": "string"
    },
    "start_line": {
      "type": "integer"
    },
    "start_byte": {
      "type": "integer"
    },
    "scan": {
      "type": "object"
    },
    "attachment": {
      "type": "string"
    }
  }
}
~~~

## report.search · 检索报告证据

桌面 · wiparse_query

**输入**　contains、report_ids，续页单独传 cursor

**结果**　命中行和扫描覆盖范围，不包含图片像素判断

宿主说明

~~~text
{contains?:string,report_ids?:[id],limit?:6,cursor?:hostToken}; full local open report or up to8 indexed report IDs; 1GiB/15sec slices; cursor alone; actual line evidence and coverage; image pixels unavailable
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "contains": {
      "type": "string"
    },
    "report_ids": {
      "type": "array"
    },
    "cursor": {
      "type": "string"
    },
    "limit": {
      "type": "integer"
    }
  }
}
~~~

## scope.list · 枚举示波器资源

桌面 · wiparse_action

**输入**　无参数，会探测设备

**结果**　资源及能力信息

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## scope.shot · 按旧索引获取截图

桌面 · MCP 不开放

**输入**　index 与 out，优先使用 instrument.capture

**结果**　截图保存信息，索引可能在重连后变化

入口限制

~~~text
Use session-bound instrument.capture.
~~~

只读限制

~~~text
Use session-bound instrument.capture.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "index": {
      "examples": [
        0
      ]
    },
    "out": {
      "examples": [
        "shot.png"
      ]
    }
  }
}
~~~

## scope.wave · 按旧索引读取波形

桌面 · MCP 不开放

**输入**　index、channel 和 points，优先使用 instrument.waveform

**结果**　通道采样信息

入口限制

~~~text
Use session-bound instrument.waveform.
~~~

只读限制

~~~text
Use session-bound instrument.waveform.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "channel": {
      "examples": [
        "CH1"
      ]
    },
    "index": {
      "examples": [
        0
      ]
    },
    "points": {
      "examples": [
        10000
      ]
    }
  }
}
~~~

## serial.inspect · 检查串口分析来源

桌面 · wiparse_query

**输入**　无参数

**结果**　来源标识、当前保留及已淘汰行数

宿主说明

~~~text
{}; current source identity and retained/evicted counts
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## serial.jump · 跳至原始行

桌面 · wiparse_action

**输入**　view_id 加从 1 开始的绝对 line

**结果**　定位结果，淘汰或切源时重取视图

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

宿主说明

~~~text
{view_id,line}; absolute 1-based line
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "view_id": {
      "type": "integer"
    },
    "line": {
      "type": "integer"
    }
  },
  "required": [
    "view_id",
    "line"
  ]
}
~~~

## serial.monitor.start · 开始主口接收

桌面 · wiparse_action

**输入**　port 与 baud 使用已核对的端口和波特率

**结果**　接收回执，再查 serial.monitor.status

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "port": {
      "type": "string",
      "examples": [
        "COM3"
      ]
    },
    "baud": {
      "type": "integer",
      "examples": [
        2000000
      ]
    }
  }
}
~~~

## serial.monitor.status · 查询接收状态

桌面 · wiparse_query · 可批量

**输入**　无参数

**结果**　监控标志、端口及波特率

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## serial.monitor.stop · 停止串口接收

桌面 · wiparse_action

**输入**　核对目标后调用，可按端口选择

**结果**　stopped 标记，检查日志保存状态

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "port": {
      "type": "string"
    }
  }
}
~~~

## serial.plot · 将日志范围绘为曲线

桌面 · wiparse_action

**输入**　view_id、scope，可选 fields。range 需 first_line 与 last_line；search 先等搜索完成

**结果**　保存 plot_id 和 view_id，继续 serial.plot.status

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

宿主说明

~~~text
{view_id,scope:all|range|selection|search,first_line?,last_line?,fields?:[{name,rule,unit?}]}; range inclusive 1-based. 1..8 fields, omit to detect. key:Vin, json:/v, csv:2, ws:2 or re: capture. Native units mV mA mW °C Hz. Poll serial.plot.status with plot_id.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "view_id": {
      "type": "integer"
    },
    "scope": {
      "type": "string",
      "enum": [
        "all",
        "range",
        "search",
        "selection"
      ]
    },
    "first_line": {
      "type": "integer"
    },
    "last_line": {
      "type": "integer"
    },
    "fields": {
      "type": "array",
      "minItems": 1,
      "maxItems": 8,
      "items": {
        "type": "object",
        "properties": {
          "name": {
            "type": "string"
          },
          "rule": {
            "type": "string"
          },
          "unit": {
            "type": "string"
          }
        },
        "required": [
          "name",
          "rule"
        ]
      }
    }
  },
  "required": [
    "view_id",
    "scope"
  ],
  "if": {
    "properties": {
      "scope": {
        "const": "range"
      }
    }
  },
  "then": {
    "required": [
      "first_line",
      "last_line"
    ]
  }
}
~~~

## serial.plot.status · 读取曲线进度与样本

桌面 · wiparse_query

**输入**　同一视图的 view_id、plot_id，channel 从 0 开始

**结果**　pending、appending、通道统计和原始行号样本页

宿主说明

~~~text
{view_id,plot_id?,offset?:0,limit?:32,channel?:0}; detected fields, counts, min/max and optional [line,value] samples; offsets index samples per channel
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "view_id": {
      "type": "integer"
    },
    "plot_id": {
      "type": "string"
    },
    "channel": {
      "type": "integer"
    },
    "offset": {
      "type": "integer",
      "minimum": 0
    },
    "limit": {
      "type": "integer"
    }
  },
  "required": [
    "view_id"
  ]
}
~~~

## serial.ports · 枚举串口

桌面 · wiparse_action

**输入**　无参数，可能触发设备枚举

**结果**　本机端口列表，不代表已连接

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## serial.read · 读取最近的实时行

桌面 · wiparse_query

**输入**　max_logs 控制上限，要求正在接收，duration 不提供延时采集

**结果**　logs、count、monitoring，非完整历史

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "max_logs": {
      "type": "integer",
      "examples": [
        100
      ]
    },
    "duration": {
      "examples": [
        2
      ]
    }
  }
}
~~~

## serial.search · 在当前视图中查找

桌面 · wiparse_action

**输入**　view_id 加 query

**结果**　检索回执，刷新 serial.view 等待搜索完成

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

宿主说明

~~~text
{view_id,query}; refresh serial.view until search_pending=false
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "view_id": {
      "type": "integer"
    },
    "query": {
      "type": "string"
    }
  },
  "required": [
    "view_id",
    "query"
  ]
}
~~~

## serial.select · 选择串口及速率

桌面 · wiparse_action

**输入**　port 或 baud 至少一个，先停止监控

**结果**　port、baud、monitoring，选择不会开始接收

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "port": {
      "type": "string",
      "examples": [
        "COM4"
      ]
    },
    "baud": {
      "type": "integer",
      "examples": [
        200000
      ]
    }
  }
}
~~~

## serial.send · 向当前串口发送字节

桌面 · wiparse_action

**输入**　hex 为十六进制字节串，先核对端口

**结果**　written 与 queued 表示已入队，设备接收须另取回执

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "hex": {
      "type": "string",
      "examples": [
        "AA55"
      ]
    }
  },
  "required": [
    "hex"
  ]
}
~~~

## serial.status · 查询串口状态

桌面 · wiparse_query

**输入**　serial.monitor.status 的别名

**结果**　按规范方法名返回状态

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## serial.view · 取得当前日志视图

桌面 · wiparse_query

**输入**　无参数

**结果**　保存 view_id、可用行范围和搜索状态

宿主说明

~~~text
{}; active tab, view_id, original line numbers, search progress
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## session.list · 列出历史会话

桌面 · wiparse_query

**输入**　limit 控制数量，旧库打开可能初始化数据库

**结果**　历史会话列表

只读限制

~~~text
The legacy database opener may initialize a schema. Use normal mode for stored sessions.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "limit": {
      "type": "integer",
      "examples": [
        20
      ]
    }
  }
}
~~~

## session.show · 查看历史会话

桌面 · wiparse_query

**输入**　id 来自 session.list

**结果**　会话及记录数量

只读限制

~~~text
The legacy database opener may initialize a schema. Use normal mode for stored sessions.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "id": {
      "type": "integer",
      "examples": [
        1
      ]
    }
  },
  "required": [
    "id"
  ]
}
~~~

## stream.validate · 校验离线事件流

桌面 · 依赖服务 · wiparse_action

**输入**　command_id、path 和 sha256

**结果**　作业标识，查询流完整性结果

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "command_id": {
      "type": "string"
    },
    "path": {
      "type": "string"
    },
    "sha256": {
      "type": "string"
    },
    "deadline_ms": {
      "type": "integer"
    }
  },
  "required": [
    "command_id",
    "path",
    "sha256"
  ]
}
~~~

## system.capabilities · 读取独立服务能力

服务专用 · MCP 不开放

**输入**　服务直连，无参数

**结果**　能力及支持状态

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## system.ui.state · 获取当前工作台

桌面 · wiparse_query

**输入**　无参数

**结果**　活动页、面板及工程状态

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## system.version · 确认桌面版本

桌面 · wiparse_query · 可批量

**输入**　无参数

**结果**　version、api、edition、name

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## test.abort · 中止当前闭环测试

桌面 · wiparse_action

**输入**　reason 记录原因

**结果**　中止请求回执，确认终态及设备状态

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "reason": {
      "type": "string",
      "examples": [
        "user"
      ]
    }
  }
}
~~~

## test.pack · 汇总闭环测试证据

桌面 · wiparse_action

**输入**　无参数

**结果**　测试报告资料及证据引用，核实运行身份

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## test.start · 启动闭环测试

桌面 · wiparse_action

**输入**　plan 为测试计划对象，先核对端口与硬件条件

**结果**　启动回执，继续 test.status 核对

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "plan": {
      "type": "object",
      "examples": [
        {
          "id": "qi_pt_smoke",
          "steps": [
            {
              "wait": {
                "phase": "pt",
                "timeout_s": 8
              }
            }
          ]
        }
      ]
    },
    "port": {
      "type": "string"
    },
    "baud": {
      "type": "integer"
    }
  },
  "required": [
    "plan"
  ]
}
~~~

## test.status · 查看闭环测试进度

桌面 · wiparse_query · 可批量

**输入**　无参数

**结果**　本轮状态及步骤信息

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## testing.cases · 查看实际用例

桌面 · wiparse_query

**输入**　offset、limit 1–20

**结果**　已配置的测试项分页，容量不代表实际数量

宿主说明

~~~text
{offset?:0,limit?:10}; actual configured items only, limit 1..20, capacity is not item count
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "offset": {
      "type": "integer",
      "minimum": 0
    },
    "limit": {
      "type": "integer",
      "minimum": 1,
      "maximum": 20
    }
  }
}
~~~

## testing.status · 检查集成测试状态

桌面 · wiparse_query · 可批量

**输入**　无参数

**结果**　当前插件、状态及执行上下文

宿主说明

~~~text
{}; actual current run ID and terminal process status; never infer formal product verdict
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## time.mapping.convert · 换算设备时间戳

桌面 · 依赖服务 · wiparse_query

**输入**　mapping、tick 字符串、boot_id、capture_session_id

**结果**　reference_s、uncertainty_s 和 quality

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "mapping": {
      "type": "object"
    },
    "tick": {
      "type": "string"
    },
    "boot_id": {
      "type": "string"
    },
    "capture_session_id": {
      "type": "string"
    }
  },
  "required": [
    "mapping",
    "tick",
    "boot_id",
    "capture_session_id"
  ]
}
~~~

## time.mapping.fit · 拟合设备时钟

桌面 · 依赖服务 · wiparse_query

**输入**　提供时钟标识、同步点 pairs、tick_hz、同步方式、不确定度和质量

**结果**　映射、残差、质量及不确定度

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "clock_id": {
      "type": "string"
    },
    "reference_clock_id": {
      "type": "string"
    },
    "boot_id": {
      "type": "string"
    },
    "capture_session_id": {
      "type": "string"
    },
    "tick_hz": {
      "type": "integer"
    },
    "sync_method": {
      "type": "string"
    },
    "pairs": {
      "type": "array"
    },
    "sync_uncertainty_s": {
      "type": "number"
    },
    "max_residual_s": {
      "type": "number"
    },
    "quality": {
      "type": "object"
    }
  },
  "required": [
    "clock_id",
    "reference_clock_id",
    "boot_id",
    "capture_session_id",
    "tick_hz",
    "sync_method",
    "pairs",
    "sync_uncertainty_s",
    "max_residual_s",
    "quality"
  ]
}
~~~

## uart.capture · 启动实验性串口采集

桌面 · 依赖服务 · wiparse_action

**输入**　command_id、resource、lease_token、session_epoch、run_dir、duration_ms，可指定 baud

**结果**　job_id，采集终止后核对文件与质量

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "command_id": {
      "type": "string"
    },
    "resource": {
      "type": "string"
    },
    "lease_token": {
      "type": "string"
    },
    "session_epoch": {
      "type": "string"
    },
    "run_dir": {
      "type": "string"
    },
    "duration_ms": {
      "type": "integer"
    },
    "baud": {
      "type": "integer"
    },
    "deadline_ms": {
      "type": "integer"
    }
  },
  "required": [
    "command_id",
    "resource",
    "lease_token",
    "session_epoch",
    "run_dir",
    "duration_ms"
  ]
}
~~~

## ui.calc.get · 获取计算器面板

桌面 · wiparse_query · 可批量

**输入**　无参数

**结果**　当前卡片与参数

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## ui.calc.set · 更新计算器表单

桌面 · wiparse_action

**输入**　card 与 fields 对象

**结果**　卡片更新结果，重新检查计算状态

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "card": {
      "examples": [
        "lc"
      ]
    },
    "fields": {
      "examples": [
        {
          "capacitance": "100",
          "inductance": "10"
        }
      ]
    }
  }
}
~~~

## ui.instrument.select · 选择仪表详情或总览

桌面 · wiparse_action

**输入**　device_id 或 overview=true

**结果**　选中的设备或总览，不代表设备已执行命令

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "device_id": {
      "examples": [
        1
      ]
    },
    "overview": {
      "examples": [
        true
      ]
    }
  }
}
~~~

## ui.panels · 调整面板开关

桌面 · wiparse_action

**输入**　serial、calculator、instruments、waveform 按需传布尔值

**结果**　更新后的界面状态

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "calculator": {
      "examples": [
        true
      ]
    },
    "instruments": {
      "examples": [
        true
      ]
    },
    "serial": {
      "examples": [
        true
      ]
    },
    "waveform": {
      "examples": [
        true
      ]
    }
  }
}
~~~

## ui.prefs · 更改界面偏好

桌面 · wiparse_action

**输入**　language、theme、debug 按需提供

**结果**　设置回执，可能持久化

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "debug": {
      "examples": [
        false
      ]
    },
    "language": {
      "examples": [
        "zh"
      ]
    },
    "theme": {
      "examples": [
        "dark"
      ]
    }
  }
}
~~~

## ui.project.add_test · 把测试加入工程

桌面 · wiparse_action

**输入**　id 为已安装插件标识

**结果**　更新后的测试清单

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "id": {
      "type": "string",
      "examples": [
        "example-smoke"
      ]
    }
  },
  "required": [
    "id"
  ]
}
~~~

## ui.project.create · 新建工程

桌面 · wiparse_action

**输入**　id 和 name，不复用已有标识

**结果**　创建回执和工程信息

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "id": {
      "type": "string",
      "examples": [
        "lot-1"
      ]
    },
    "name": {
      "type": "string",
      "examples": [
        "Lot 1"
      ]
    }
  },
  "required": [
    "id"
  ]
}
~~~

## ui.project.list · 刷新工程清单

桌面 · wiparse_action

**输入**　可能持久化当前工程选择，属于操作

**结果**　工程列表与当前工程

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

宿主说明

~~~text
Refreshes and persists current project selection. Requires action mode.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## ui.project.remove_test · 将测试移出工程

桌面 · wiparse_action

**输入**　id 为已加入的插件标识，先确认目标

**结果**　移除回执，另查历史报告

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "id": {
      "type": "string",
      "examples": [
        "example-smoke"
      ]
    }
  },
  "required": [
    "id"
  ]
}
~~~

## ui.project.select · 切换活动工程

桌面 · wiparse_action

**输入**　id 来自工程列表

**结果**　新工程身份，原报告游标失效

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "id": {
      "type": "string",
      "examples": [
        "default"
      ]
    }
  },
  "required": [
    "id"
  ]
}
~~~

## ui.report.browser · 旧版报告目录入口

桌面 · wiparse_action

**输入**　已停用，改用 ui.project.select 和 ui.report.open

**结果**　返回迁移提示，不能据此推定打开成功

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

宿主说明

~~~text
Deprecated. Use ui.project.select and ui.report.open
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## ui.report.open · 在报告页定位文件

桌面 · wiparse_action

**输入**　path 必须在当前工程下，view 可省略，可选 overlay

**结果**　打开回执，正文用 report.read

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "path": {
      "type": "string",
      "examples": [
        "D:/data/projects/default/tests/example-smoke/runs/x/artifacts/logs/hub.log"
      ]
    },
    "view": {
      "type": "string"
    },
    "overlay": {
      "type": "boolean"
    }
  },
  "required": [
    "path"
  ]
}
~~~

## ui.serial.browser · 设置日志浏览目录

桌面 · wiparse_action

**输入**　dir 为本地目录

**结果**　目录选择结果

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "dir": {
      "type": "string",
      "examples": [
        "D:/logs"
      ]
    }
  },
  "required": [
    "dir"
  ]
}
~~~

## ui.serial.clear · 清空串口显示

桌面 · wiparse_action

**输入**　先保留需要的行并确认当前标签

**结果**　清空回执，旧选区不可复用

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## ui.serial.close · 关闭日志标签

桌面 · wiparse_action

**输入**　tab_id 来自 log.tabs.list

**结果**　关闭回执，原视图失效

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "tab_id": {
      "examples": [
        1
      ]
    }
  }
}
~~~

## ui.serial.filter · 更改日志筛选

桌面 · wiparse_action

**输入**　query、tab_id

**结果**　筛选结果与标签状态

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "query": {
      "type": "string",
      "examples": [
        "ASK"
      ]
    },
    "tab_id": {
      "type": "integer",
      "examples": [
        0
      ]
    }
  },
  "required": [
    "query"
  ]
}
~~~

## ui.serial.name · 更改日志名称

桌面 · wiparse_action

**输入**　name 为显示名

**结果**　当前名称

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "name": {
      "type": "string",
      "examples": [
        "Live Packet Log"
      ]
    }
  },
  "required": [
    "name"
  ]
}
~~~

## ui.serial.open · 打开离线串口日志

桌面 · wiparse_action

**输入**　path 为已批准的本地文件

**结果**　打开回执，用 serial.view 核对来源

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "path": {
      "type": "string",
      "examples": [
        "log.txt"
      ]
    }
  },
  "required": [
    "path"
  ]
}
~~~

## ui.serial.tab · 切换日志标签

桌面 · wiparse_action

**输入**　tab_id 来自当前列表

**结果**　当前标签，切换后重新读取 view_id

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "tab_id": {
      "type": "integer",
      "examples": [
        0
      ]
    }
  },
  "required": [
    "tab_id"
  ]
}
~~~

## ui.show · 切换主页面

桌面 · wiparse_action

**输入**　tab 采用 serial、data_analysis、instruments、waveform、test_tool、test_report 或 calculator

**结果**　切页回执，随后可用 ui.state 检查

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "tab": {
      "type": "string",
      "examples": [
        "serial"
      ]
    }
  },
  "required": [
    "tab"
  ]
}
~~~

## ui.state · 查看工作台快照

桌面 · wiparse_query · 可批量

**输入**　system.ui.state 的别名

**结果**　桌面当前状态

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## ui.test_tool.browser · 选择插件目录

桌面 · wiparse_action

**输入**　dir 只指向可信插件集

**结果**　目录更新结果

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "dir": {
      "type": "string",
      "examples": [
        "plugins"
      ]
    }
  },
  "required": [
    "dir"
  ]
}
~~~

## ui.test_tool.config.archive · 归档测试配置

桌面 · wiparse_action

**输入**　plugin、config_id 和预期版本、哈希

**结果**　archive_id 与预检失效标记

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "plugin": {
      "type": "string",
      "examples": [
        "hub-workspace-demo"
      ]
    },
    "config_id": {
      "type": "string"
    },
    "expected_revision": {
      "type": "integer"
    },
    "expected_sha256": {
      "type": "string"
    }
  },
  "required": [
    "config_id",
    "expected_revision",
    "expected_sha256"
  ]
}
~~~

## ui.test_tool.config.archives · 列出归档

桌面 · wiparse_query

**输入**　plugin

**结果**　归档项、原标识与时间

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "plugin": {
      "examples": [
        "hub-workspace-demo"
      ]
    }
  }
}
~~~

## ui.test_tool.config.batch · 批量改配置属性

桌面 · wiparse_action

**输入**　plugin、ids、expected，按需给 enabled 或 tags

**结果**　批次结果与更新状态

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "plugin": {
      "type": "string",
      "examples": [
        "hub-workspace-demo"
      ]
    },
    "ids": {
      "type": "array"
    },
    "expected": {
      "type": "object"
    },
    "enabled": {
      "type": "boolean"
    },
    "tags": {
      "type": "array"
    }
  },
  "required": [
    "ids",
    "expected"
  ]
}
~~~

## ui.test_tool.config.create · 新建配置草稿

桌面 · wiparse_action

**输入**　plugin、config_id

**结果**　草稿，需单独保存

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "plugin": {
      "type": "string",
      "examples": [
        "hub-workspace-demo"
      ]
    },
    "config_id": {
      "type": "string"
    }
  },
  "required": [
    "config_id"
  ]
}
~~~

## ui.test_tool.config.duplicate · 复制为新草稿

桌面 · wiparse_action

**输入**　plugin、config_id、new_id

**结果**　复制的草稿，保留原件

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "plugin": {
      "type": "string",
      "examples": [
        "hub-workspace-demo"
      ]
    },
    "config_id": {
      "type": "string"
    },
    "new_id": {
      "type": "string"
    }
  },
  "required": [
    "config_id",
    "new_id"
  ]
}
~~~

## ui.test_tool.config.export · 导出配置包

桌面 · wiparse_action

**输入**　plugin、file，可用 ids 选择范围

**结果**　受控目录的导出回执

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "plugin": {
      "type": "string",
      "examples": [
        "hub-workspace-demo"
      ]
    },
    "file": {
      "type": "string"
    },
    "ids": {
      "type": "array"
    }
  },
  "required": [
    "file"
  ]
}
~~~

## ui.test_tool.config.get · 读取单项配置

桌面 · wiparse_query

**输入**　plugin、config_id

**结果**　配置值、schema、revision、sha256，脱敏值不可回写

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "plugin": {
      "type": "string",
      "examples": [
        "hub-workspace-demo"
      ]
    },
    "config_id": {
      "type": "string"
    }
  },
  "required": [
    "config_id"
  ]
}
~~~

## ui.test_tool.config.import · 导入配置包

桌面 · wiparse_action

**输入**　plugin、file、strategy，可先 validate_only；替换需原版本

**结果**　校验、冲突和导入结果

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "plugin": {
      "type": "string",
      "examples": [
        "hub-workspace-demo"
      ]
    },
    "file": {
      "type": "string"
    },
    "strategy": {
      "type": "string"
    },
    "validate_only": {
      "type": "boolean"
    },
    "expected": {
      "type": "object"
    }
  },
  "required": [
    "file"
  ]
}
~~~

## ui.test_tool.config.list · 列出插件测试配置

桌面 · wiparse_query

**输入**　plugin，可按 limit 限量

**结果**　配置行、版本与选择状态

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "plugin": {
      "type": "string",
      "examples": [
        "hub-workspace-demo"
      ]
    },
    "limit": {
      "type": "integer"
    }
  }
}
~~~

## ui.test_tool.config.restore · 从归档恢复

桌面 · wiparse_action

**输入**　plugin、archive_id，先检查标识冲突

**结果**　恢复后的配置与新版本

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "plugin": {
      "type": "string",
      "examples": [
        "hub-workspace-demo"
      ]
    },
    "archive_id": {
      "type": "string"
    }
  },
  "required": [
    "archive_id"
  ]
}
~~~

## ui.test_tool.config.save · 保存测试配置

桌面 · wiparse_action

**输入**　plugin、config_id、value、expected_revision、expected_sha256，新建时版本为 0 且哈希为空串

**结果**　新版本与哈希，保存后重新预检

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "plugin": {
      "type": "string",
      "examples": [
        "hub-workspace-demo"
      ]
    },
    "config_id": {
      "type": "string"
    },
    "value": {
      "type": "object"
    },
    "expected_revision": {
      "type": "integer"
    },
    "expected_sha256": {
      "type": "string"
    },
    "operation": {
      "type": "string"
    }
  },
  "required": [
    "config_id",
    "value",
    "expected_revision",
    "expected_sha256"
  ]
}
~~~

## ui.test_tool.config.validate · 校验配置内容

桌面 · wiparse_action

**输入**　plugin、value 为候选配置

**结果**　valid、errors，成功响应仍需检查 valid

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "plugin": {
      "type": "string",
      "examples": [
        "hub-workspace-demo"
      ]
    },
    "value": {
      "type": "object"
    }
  },
  "required": [
    "value"
  ]
}
~~~

## ui.test_tool.matrix.get · 查看测试矩阵

桌面 · wiparse_query

**输入**　plugin，按需使用 refresh 与 limit

**结果**　核对 run_id、各项 id、attempt 和 result_ref

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "plugin": {
      "type": "string",
      "examples": [
        "hub-workspace-demo"
      ]
    },
    "refresh": {
      "type": "boolean"
    },
    "limit": {
      "type": "integer"
    }
  }
}
~~~

## ui.test_tool.preflight.state · 检查预检状态

桌面 · wiparse_query

**输入**　plugin

**结果**　预检记录与有效性

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "plugin": {
      "examples": [
        "hub-workspace-demo"
      ]
    }
  }
}
~~~

## ui.test_tool.project.get · 查看插件共享参数

桌面 · wiparse_query

**输入**　plugin

**结果**　共享实例与版本信息

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "plugin": {
      "examples": [
        "hub-workspace-demo"
      ]
    }
  }
}
~~~

## ui.test_tool.project.migration.commit · 应用已审阅迁移

桌面 · wiparse_action

**输入**　plugin、plan_sha256，冲突后重新预览

**结果**　迁移提交结果及受影响配置

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "plugin": {
      "type": "string",
      "examples": [
        "hub-workspace-demo"
      ]
    },
    "plan_sha256": {
      "type": "string"
    }
  },
  "required": [
    "plan_sha256"
  ]
}
~~~

## ui.test_tool.project.migration.preview · 预览旧配置迁移

桌面 · wiparse_action

**输入**　plugin

**结果**　候选值、冲突与 plan_sha256

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "plugin": {
      "examples": [
        "hub-workspace-demo"
      ]
    }
  }
}
~~~

## ui.test_tool.project.save · 保存共享参数

桌面 · wiparse_action

**输入**　plugin、value 和预期版本、哈希

**结果**　共享实例新版本，相关用例需重新预检

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "plugin": {
      "type": "string",
      "examples": [
        "hub-workspace-demo"
      ]
    },
    "value": {
      "type": "object"
    },
    "expected_revision": {
      "type": "integer"
    },
    "expected_sha256": {
      "type": "string"
    }
  },
  "required": [
    "value",
    "expected_revision",
    "expected_sha256"
  ]
}
~~~

## ui.test_tool.project.validate · 校验共享参数

桌面 · wiparse_action

**输入**　plugin 和候选 value

**结果**　校验结果及警告

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "plugin": {
      "type": "string",
      "examples": [
        "hub-workspace-demo"
      ]
    },
    "value": {
      "type": "object"
    }
  },
  "required": [
    "value"
  ]
}
~~~

## ui.test_tool.result.get · 读取指定尝试的结果

桌面 · wiparse_query

**输入**　plugin、config_id、run_id、attempt 必须来自同一行

**结果**　available、证据引用及详情，失配重新读矩阵

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "plugin": {
      "type": "string",
      "examples": [
        "hub-workspace-demo"
      ]
    },
    "config_id": {
      "type": "string"
    },
    "run_id": {
      "type": "string"
    },
    "attempt": {
      "type": "integer"
    }
  },
  "required": [
    "config_id",
    "run_id",
    "attempt"
  ]
}
~~~

## ui.test_tool.run · 预检或启动插件

桌面 · wiparse_action

**输入**　id、preflight、params，启动前确认实际执行模式

**结果**　运行请求回执，须继续检查运行和报告

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "id": {
      "type": "string",
      "examples": [
        "plugin-id"
      ]
    },
    "preflight": {
      "type": "boolean",
      "examples": [
        true
      ]
    },
    "params": {
      "type": "object"
    }
  },
  "required": [
    "id"
  ]
}
~~~

## ui.test_tool.run.control · 控制已启动的测试

桌面 · wiparse_action

**输入**　plugin、run_id、action，核对运行标识

**结果**　控制请求回执，继续检查状态

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "plugin": {
      "type": "string",
      "examples": [
        "hub-workspace-demo"
      ]
    },
    "action": {
      "type": "string",
      "examples": [
        "pause"
      ]
    },
    "run_id": {
      "type": "string",
      "examples": [
        "current-run-id"
      ]
    }
  },
  "required": [
    "action",
    "run_id"
  ]
}
~~~

## ui.test_tool.stop · 请求停止插件

桌面 · wiparse_action

**输入**　确认当前运行归属

**结果**　停止请求回执，检查实际终态

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## ui.wave.browser · 设置波形浏览目录

桌面 · wiparse_action

**输入**　dir 为本地目录

**结果**　目录选择结果

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "dir": {
      "type": "string",
      "examples": [
        "D:/waves"
      ]
    }
  },
  "required": [
    "dir"
  ]
}
~~~

## ui.wave.bus · 设置总线参数

桌面 · wiparse_action

**输入**　kind、signal 和具体总线设置

**结果**　总线配置状态，解码结果另查

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "kind": {
      "examples": [
        "ddsss"
      ]
    },
    "sequence": {
      "examples": [
        "seqa"
      ]
    },
    "signal": {
      "examples": [
        0
      ]
    }
  }
}
~~~

## ui.wave.close · 关闭波形

桌面 · wiparse_action

**输入**　确认当前文档

**结果**　关闭回执，停止使用旧解码代次

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## ui.wave.cursor · 移动时间光标

桌面 · wiparse_action

**输入**　x1、x2 单位为秒

**结果**　光标位置与视图回执

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "x1": {
      "examples": [
        0
      ]
    },
    "x2": {
      "examples": [
        0.001
      ]
    }
  }
}
~~~

## ui.wave.fit · 恢复波形自适应

桌面 · wiparse_action

**输入**　无参数

**结果**　视图调整回执

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## ui.wave.open · 加载波形文件

桌面 · wiparse_action

**输入**　path 为波形文件路径

**结果**　加载请求回执，用 wave.channels 核对

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "path": {
      "type": "string",
      "examples": [
        "wave.csv"
      ]
    }
  },
  "required": [
    "path"
  ]
}
~~~

## ui.wave.select · 切换波形

桌面 · wiparse_action

**输入**　index 为文档索引

**结果**　当前选中的波形信息

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "index": {
      "type": "integer",
      "examples": [
        0
      ]
    }
  },
  "required": [
    "index"
  ]
}
~~~

## wave.analyze · 提交离线波形分析

桌面 · 依赖服务 · wiparse_action

**输入**　command_id、path、sha256、channel、analysis、quality，按分析类型提供 options、provenance 或 low_channel

**结果**　job_id 和 state，按 job.get 追踪

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "command_id": {
      "type": "string"
    },
    "path": {
      "type": "string"
    },
    "sha256": {
      "type": "string"
    },
    "deadline_ms": {
      "type": "integer"
    },
    "channel": {
      "type": "integer"
    },
    "analysis": {
      "type": "string"
    },
    "low_channel": {
      "type": "integer"
    },
    "options": {
      "type": "object"
    },
    "quality": {
      "type": "object"
    },
    "provenance": {
      "type": "object"
    }
  },
  "required": [
    "command_id",
    "path",
    "sha256"
  ]
}
~~~

## wave.channels · 查看波形通道

桌面 · wiparse_query

**输入**　无参数

**结果**　通道、单位、已缓存测量和等待标志

宿主说明

~~~text
{}; actual cached channel measurements, units and pending flags
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {}
}
~~~

## wave.decode · 启动波形协议解析

桌面 · wiparse_action

**输入**　kind、signal 及协议要求的通道或门限

**结果**　保存 generation，再查 wave.decode.status

只读限制

~~~text
Action disabled by WIPARSE_MCP_READ_ONLY.
~~~

宿主说明

~~~text
{kind:string,signal:0,threshold?:volts,baud?:number,ui_us?:number,scl?:index,sda?:index,clk?:index,mosi?:index,miso?:index,cs?:index,ws?:index,sd?:index}; I2C requires scl+sda; SPI requires clk+mosi; I2S requires clk+ws+sd; existing loaded channel only; protocol must be specified by user
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "kind": {
      "type": "string"
    },
    "signal": {
      "type": "integer"
    },
    "threshold": {
      "type": "number"
    },
    "baud": {
      "type": "number"
    },
    "ui_us": {
      "type": "number"
    },
    "scl": {
      "type": "integer"
    },
    "sda": {
      "type": "integer"
    },
    "clk": {
      "type": "integer"
    },
    "mosi": {
      "type": "integer"
    },
    "miso": {
      "type": "integer"
    },
    "cs": {
      "type": "integer"
    },
    "ws": {
      "type": "integer"
    },
    "sd": {
      "type": "integer"
    }
  },
  "required": [
    "kind"
  ]
}
~~~

## wave.decode.status · 查询解码进度

桌面 · wiparse_query

**输入**　只传上次回执的 generation

**结果**　pending 为假后读取报文

宿主说明

~~~text
{generation}; poll until pending=false
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "generation": {
      "type": "integer"
    }
  },
  "required": [
    "generation"
  ],
  "additionalProperties": false
}
~~~

## wave.export · 导出历史曲线

桌面 · MCP 不开放

**输入**　session_id、out、format；建议本机 CLI，禁止覆盖已有数据

**结果**　path、count、format

入口限制

~~~text
Local CLI export only. Use wave.session with limit/offset.
~~~

只读限制

~~~text
Local CLI export only. Use wave.session with limit/offset.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "session_id": {
      "type": "integer",
      "examples": [
        1
      ]
    },
    "out": {
      "type": "string",
      "examples": [
        "wave.csv"
      ]
    },
    "format": {
      "type": "string",
      "examples": [
        "csv"
      ]
    },
    "channels": {
      "type": "string"
    }
  },
  "required": [
    "session_id",
    "out"
  ]
}
~~~

## wave.frames · 筛选解码报文

桌面 · wiparse_query

**输入**　offset、limit 1–20，可按 contains、errors_only 筛选

**结果**　帧索引和报文页，SCP 数据帧不列 PING

宿主说明

~~~text
{offset?:0,limit?:10,contains?:string,errors_only?:false}; limit 1..20; SCP PING excluded; original frame indices retained
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "offset": {
      "type": "integer",
      "minimum": 0
    },
    "limit": {
      "type": "integer",
      "minimum": 1,
      "maximum": 20
    },
    "contains": {
      "type": "string"
    },
    "errors_only": {
      "type": "boolean"
    }
  }
}
~~~

## wave.measure · 测量波形区间

桌面 · wiparse_query

**输入**　channel 为通道索引，start_s 和 end_s 为秒

**结果**　指定区间的测量值，检查有效样本数

宿主说明

~~~text
{channel:0,start_s?:number,end_s?:number}; exact local measurement, no raw samples uploaded
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "channel": {
      "type": "integer"
    },
    "start_s": {
      "type": "number"
    },
    "end_s": {
      "type": "number"
    }
  },
  "required": [
    "channel"
  ]
}
~~~

## wave.session · 读取历史指标曲线

桌面 · wiparse_query

**输入**　session_id、channels，建议始终传正数 limit 和 offset

**结果**　points、offset、next_offset，按页合并并核对覆盖

只读限制

~~~text
The legacy database opener may initialize a schema. Use normal mode for stored sessions.
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "session_id": {
      "type": "integer",
      "examples": [
        1
      ]
    },
    "channels": {
      "type": "string",
      "examples": [
        "v_in,i_in"
      ]
    },
    "from": {
      "type": "number"
    },
    "to": {
      "type": "number"
    },
    "limit": {
      "type": "integer",
      "minimum": 1,
      "maximum": 10000,
      "examples": [
        500
      ]
    },
    "offset": {
      "type": "integer",
      "minimum": 0,
      "examples": [
        0
      ]
    },
    "format": {
      "examples": [
        "json"
      ]
    }
  },
  "required": [
    "session_id"
  ]
}
~~~

## wave.timing · 计算时序或双通道死区

桌面 · wiparse_query

**输入**　channel、threshold，可给第二通道及独立门限

**结果**　时序统计，检查边沿数量和覆盖区间

宿主说明

~~~text
{channel:index,threshold:number,start_s?:number,end_s?:number,other_channel?:index,other_threshold?:number,stage?:string}; amplitude thresholds use each channel native unit reported by wave.channels; seconds; explicit threshold, synchronized channels for dead time; frequency/period jitter/high-low pulse width, no inferred product verdict or Qi stage
~~~

参数结构与示例值

~~~json
{
  "type": "object",
  "properties": {
    "channel": {
      "type": "integer"
    },
    "threshold": {
      "type": "number"
    },
    "start_s": {
      "type": "number"
    },
    "end_s": {
      "type": "number"
    },
    "other_channel": {
      "type": "integer"
    },
    "other_threshold": {
      "type": "number"
    },
    "stage": {
      "type": "string"
    }
  },
  "required": [
    "channel",
    "threshold"
  ]
}
~~~
