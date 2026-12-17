# WiParse MCP · 1.2.8

客户端先完成 initialize 和 tools/list。下方示例为 tools/call 的 params。结果取 content[0].text 的 JSON，检查 isError、ok 及各项状态。写操作需人工核对授权与来源，示例不会自动运行。

## wiparse_brief · 日志摘要

since_row 从 0 开始，detail 可选 qi、m、alerts。

log.brief 的摘要，不能替代全量历史。

~~~json
{
  "name": "wiparse_brief",
  "arguments": {
    "since_row": 0,
    "detail": "alerts"
  }
}
~~~

输入 Schema

~~~json
{
  "type": "object",
  "properties": {
    "since_row": {
      "type": "integer",
      "minimum": 0,
      "default": 0
    },
    "detail": {
      "type": "string",
      "enum": [
        "qi",
        "m",
        "alerts"
      ]
    }
  },
  "additionalProperties": false,
  "$schema": "http://json-schema.org/draft-07/schema#"
}
~~~

## wiparse_test · 闭环测试

start 需 plan，可传 port、baud。abort 可传 reason。先确认测试对象，status 可查询。

按 action 返回启动、进度、中止或报告资料。

~~~json
{
  "name": "wiparse_test",
  "arguments": {
    "action": "status"
  }
}
~~~

输入 Schema

~~~json
{
  "type": "object",
  "properties": {
    "action": {
      "type": "string",
      "enum": [
        "start",
        "status",
        "abort",
        "pack"
      ]
    },
    "plan": {
      "type": "object",
      "additionalProperties": {},
      "description": "TestPlan JSON for start"
    },
    "port": {
      "type": "string"
    },
    "baud": {
      "type": "integer",
      "exclusiveMinimum": 0
    },
    "reason": {
      "type": "string"
    }
  },
  "required": [
    "action"
  ],
  "additionalProperties": false,
  "$schema": "http://json-schema.org/draft-07/schema#"
}
~~~

## wiparse_select · 设置串口

port、baud 至少一个，先停止监控，不会自动打开。

返回 serial.select 回执。

~~~json
{
  "name": "wiparse_select",
  "arguments": {
    "baud": 115200
  }
}
~~~

输入 Schema

~~~json
{
  "type": "object",
  "properties": {
    "port": {
      "type": "string"
    },
    "baud": {
      "type": "integer",
      "exclusiveMinimum": 0
    }
  },
  "additionalProperties": false,
  "$schema": "http://json-schema.org/draft-07/schema#"
}
~~~

## wiparse_send · 发送串口数据

仅在已授权且端口身份已核对时使用，示例字节禁止直接发送到未知设备。

queued 或 written 不代表设备确认。

~~~json
{
  "name": "wiparse_send",
  "arguments": {
    "hex": "AA55"
  }
}
~~~

输入 Schema

~~~json
{
  "type": "object",
  "properties": {
    "hex": {
      "type": "string",
      "description": "Hex bytes, e.g. AA55"
    }
  },
  "required": [
    "hex"
  ],
  "additionalProperties": false,
  "$schema": "http://json-schema.org/draft-07/schema#"
}
~~~

## wiparse_report_pack · 汇总测试证据

确认本次测试已完成及归属，按操作权限调用。

返回 test.pack 的报告数据与引用。

~~~json
{
  "name": "wiparse_report_pack",
  "arguments": {}
}
~~~

输入 Schema

~~~json
{
  "type": "object",
  "properties": {},
  "$schema": "http://json-schema.org/draft-07/schema#"
}
~~~

## wiparse_ui · 工作台控制

按 op 枚举选择操作，params 对照对应方法，show 可单独传 tab。实际权限按目标方法检查。

返回对应 UI 或仪表方法回执。

~~~json
{
  "name": "wiparse_ui",
  "arguments": {
    "op": "state"
  }
}
~~~

输入 Schema

~~~json
{
  "type": "object",
  "properties": {
    "op": {
      "type": "string",
      "enum": [
        "state",
        "show",
        "panels",
        "prefs",
        "serial.open",
        "serial.close",
        "serial.clear",
        "serial.filter",
        "serial.tab",
        "serial.name",
        "serial.browser",
        "wave.open",
        "wave.close",
        "wave.select",
        "wave.browser",
        "wave.bus",
        "wave.cursor",
        "wave.fit",
        "calc.get",
        "calc.set",
        "instrument.select",
        "instrument.scan",
        "instrument.list",
        "instrument.overview",
        "instrument.connect",
        "instrument.connect_all",
        "instrument.disconnect",
        "instrument.measure",
        "instrument.capture",
        "instrument.waveform",
        "instrument.waveform_source",
        "instrument.job.get",
        "test_tool.run.control",
        "instrument.command",
        "agent.tasks",
        "report.open",
        "report.browser",
        "project.list",
        "project.select",
        "project.create",
        "project.add_test",
        "project.remove_test",
        "test_tool.run",
        "test_tool.stop",
        "test_tool.config.validate",
        "test_tool.config.list",
        "test_tool.config.get",
        "test_tool.config.create",
        "test_tool.config.save",
        "test_tool.config.duplicate",
        "test_tool.config.archive",
        "test_tool.config.restore",
        "test_tool.config.import",
        "test_tool.config.export",
        "test_tool.config.batch",
        "test_tool.config.archives",
        "test_tool.project.get",
        "test_tool.project.save",
        "test_tool.project.validate",
        "test_tool.project.migration.preview",
        "test_tool.project.migration.commit",
        "test_tool.result.get",
        "test_tool.matrix.get",
        "test_tool.preflight.state",
        "test_tool.browser"
      ]
    },
    "tab": {
      "type": "string",
      "enum": [
        "serial",
        "calculator",
        "instruments",
        "waveform",
        "data_analysis",
        "test_report",
        "test_tool"
      ],
      "description": "For op=show; also accepted inside params.tab"
    },
    "params": {
      "type": "object",
      "additionalProperties": {},
      "description": "Op params. instrument.overview: {}. instrument.command: {device_id, command}. project.list: {}. project.select/create: {id} (+ name). project.add_test/remove_test: {id}. report.open: {path, view?, overlay?}; omit view for automatic file type; JSON/JSONL opens in the report viewer. Path must be under the active project; never dumps file bodies. test_tool.run: {id, preflight?, params?} (params overlay Hub form, e.g. {port, triggers}). test_tool.stop: {}."
    }
  },
  "required": [
    "op"
  ],
  "additionalProperties": false,
  "$schema": "http://json-schema.org/draft-07/schema#"
}
~~~

## wiparse_catalog · 发现接口

按 filter 筛选并沿 next_offset 翻页。更新主程序后传 refresh。

返回 host_methods、read_only 和带 tool、batch、reason 的方法页。

~~~json
{
  "name": "wiparse_catalog",
  "arguments": {
    "filter": "serial",
    "limit": 8
  }
}
~~~

输入 Schema

~~~json
{
  "type": "object",
  "properties": {
    "filter": {
      "type": "string",
      "maxLength": 96,
      "default": ""
    },
    "offset": {
      "type": "integer",
      "minimum": 0,
      "maximum": 10000,
      "default": 0
    },
    "limit": {
      "type": "integer",
      "minimum": 1,
      "maximum": 32,
      "default": 12
    },
    "refresh": {
      "type": "boolean",
      "default": false
    }
  },
  "additionalProperties": false,
  "$schema": "http://json-schema.org/draft-07/schema#"
}
~~~

## wiparse_query · 单项查询

method 必须标记为查询。只读连接禁止部分历史库查询及保留数据集。

返回方法数据或失败信封，核对 pending、complete 和游标。

~~~json
{
  "name": "wiparse_query",
  "arguments": {
    "method": "system.version",
    "params": {}
  }
}
~~~

输入 Schema

~~~json
{
  "type": "object",
  "properties": {
    "method": {
      "type": "string",
      "minLength": 1,
      "maxLength": 96
    },
    "params": {
      "type": "object",
      "additionalProperties": {},
      "default": {}
    }
  },
  "required": [
    "method"
  ],
  "additionalProperties": false,
  "$schema": "http://json-schema.org/draft-07/schema#"
}
~~~

## wiparse_action · 执行已授权操作

确认用户授权、对象身份与参数。示例会切换页面。

返回业务回执。超时先核对状态，禁止自动重发。

~~~json
{
  "name": "wiparse_action",
  "arguments": {
    "method": "ui.show",
    "params": {
      "tab": "serial"
    }
  }
}
~~~

输入 Schema

~~~json
{
  "type": "object",
  "properties": {
    "method": {
      "type": "string",
      "minLength": 1,
      "maxLength": 96
    },
    "params": {
      "type": "object",
      "additionalProperties": {},
      "default": {}
    }
  },
  "required": [
    "method"
  ],
  "additionalProperties": false,
  "$schema": "http://json-schema.org/draft-07/schema#"
}
~~~

## wiparse_batch · 批量查询

仅接受 batch=true 的独立查询，一批 1–8 项，并行上限 3。

按序返回 data.results，部分失败仍应保留成功项，非原子快照。

~~~json
{
  "name": "wiparse_batch",
  "arguments": {
    "calls": [
      {
        "method": "system.version"
      },
      {
        "method": "ui.state"
      }
    ]
  }
}
~~~

输入 Schema

~~~json
{
  "type": "object",
  "properties": {
    "calls": {
      "type": "array",
      "items": {
        "type": "object",
        "properties": {
          "method": {
            "type": "string",
            "minLength": 1,
            "maxLength": 96
          },
          "params": {
            "type": "object",
            "additionalProperties": {},
            "default": {}
          }
        },
        "required": [
          "method"
        ],
        "additionalProperties": false
      },
      "minItems": 1,
      "maxItems": 8
    }
  },
  "required": [
    "calls"
  ],
  "additionalProperties": false,
  "$schema": "http://json-schema.org/draft-07/schema#"
}
~~~
