'use strict';

/**
 * Agent 事件协议。
 *
 * 主进程通过 `webContents.send('silo:agent:event', { runId, event })` 推送，
 * 渲染进程按 type 分派。新增能力（例如电脑控制）时优先复用这些类型：
 *   plan / action / observation / approval 已经预留，界面无需重做。
 */

const EVENT_TYPES = {
  RUN_START: 'run-start',
  MODEL: 'model',
  PHASE: 'phase',
  STATUS: 'status',
  STEP: 'step',
  STEP_DELTA: 'step-delta',
  TOOL_RESULT: 'tool-result',
  SOURCES: 'sources',
  DELTA: 'delta',
  USAGE: 'usage',
  APPROVAL_REQUEST: 'approval-request',
  DONE: 'done',
  ERROR: 'error',
};

/** 步骤种类：界面已按 kind 渲染，未来接入电脑工具时无需改结构 */
const STEP_KINDS = ['think', 'tool', 'plan', 'action', 'observation', 'approval'];

module.exports = { EVENT_TYPES, STEP_KINDS };
