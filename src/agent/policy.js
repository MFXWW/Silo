'use strict';

/**
 * 工具审批策略占位。
 *
 * 本轮不包含电脑控制工具，因此这里始终返回允许；
 * 未来接入鼠标/键盘/文件/进程等工具时，`risk` 为 write / control 的工具
 * 默认应转为人工审批，由界面弹出 approval-request。
 */

const RISK = {
  READ: 'read',
  WRITE: 'write',
  CONTROL: 'control',
};

const RISK_VALUES = new Set(Object.values(RISK));

function riskOf(tool) {
  const risk = String(tool?.risk || '').toLowerCase();
  return RISK_VALUES.has(risk) ? risk : RISK.READ;
}

/** 只读工具免审批，其余默认需要审批 */
function requiresApproval(tool) {
  return riskOf(tool) !== RISK.READ;
}

/** 当前版本没有控制类工具，统一放行 */
function check() {
  return { allow: true };
}

module.exports = { RISK, riskOf, requiresApproval, check };
