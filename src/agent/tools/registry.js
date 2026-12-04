'use strict';

/**
 * 电脑操作工具注册表（本轮为空）。
 *
 * 一个工具的形状：
 *   {
 *     name, description, parameters,        // OpenAI function-calling 兼容
 *     risk: 'read' | 'write' | 'control',   // 决定是否需要审批
 *     execute(args, ctx)                    // ctx = { signal, emit, sessionId }
 *   }
 *
 * 后续实现屏幕读取、鼠标点击、键盘输入、窗口/文件操作时，
 * 在 tools/ 下新增模块并 register() 即可；引擎与界面已经能渲染步骤与审批。
 */

const tools = new Map();

function register(tool) {
  if (!tool || !tool.name) throw new Error('工具必须有 name');
  tools.set(tool.name, tool);
  return tool;
}

function list() {
  return [...tools.values()];
}

function get(name) {
  return tools.get(name) || null;
}

/** 转成请求模型时用的 tools 数组；空注册表返回空数组 */
function toOpenAITools() {
  return list().map((t) => ({
    type: 'function',
    function: { name: t.name, description: t.description, parameters: t.parameters },
  }));
}

module.exports = { register, list, get, toOpenAITools };
