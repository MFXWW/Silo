'use strict';

/**
 * API Key 加密存储
 * - 在 Electron 里优先用 safeStorage（Windows 上即 DPAPI，密文与当前系统账户绑定）
 * - 纯 Node 环境（npm run serve / 测试）降级为 AES-256-GCM，密钥随机生成在 data/.keyring
 * 两种方式密文都带版本号；换机器 / 文件损坏时解密失败返回空串，由用户重新填写
 */

const fs = require('fs');
const path = require('path');
const crypto = require('crypto');

let safeStorageProbed = false;
let safeStorageRef = null;

function getSafeStorage() {
  if (safeStorageProbed) return safeStorageRef;
  safeStorageProbed = true;
  try {
    const electron = require('electron');
    const ss = electron && electron.safeStorage;
    if (ss && typeof ss.isEncryptionAvailable === 'function' && ss.isEncryptionAvailable()) {
      safeStorageRef = ss;
    }
  } catch {
    /* 非 Electron 环境 */
  }
  return safeStorageRef;
}

function localKey(dataDir) {
  const file = path.join(dataDir, '.keyring');
  try {
    const buf = fs.readFileSync(file);
    if (buf.length === 32) return buf;
  } catch {}
  const key = crypto.randomBytes(32);
  fs.mkdirSync(dataDir, { recursive: true });
  fs.writeFileSync(file, key, { mode: 0o600 });
  return key;
}

/** 加密：返回可写入 JSON 的 { v, data } */
function encryptKey(text, dataDir) {
  const value = String(text || '');
  if (!value) return null;
  const ss = getSafeStorage();
  if (ss) {
    try {
      return { v: 1, data: ss.encryptString(value).toString('base64') };
    } catch {}
  }
  const key = localKey(dataDir);
  const iv = crypto.randomBytes(12);
  const cipher = crypto.createCipheriv('aes-256-gcm', key, iv);
  const enc = Buffer.concat([cipher.update(value, 'utf8'), cipher.final()]);
  const tag = cipher.getAuthTag();
  return { v: 2, data: Buffer.concat([iv, tag, enc]).toString('base64') };
}

/** 解密：任何异常都安全失败，返回空串 */
function decryptKey(obj, dataDir) {
  if (!obj || typeof obj !== 'object' || typeof obj.data !== 'string') return '';
  try {
    const buf = Buffer.from(obj.data, 'base64');
    if (obj.v === 1) {
      const ss = getSafeStorage();
      if (!ss) return '';
      return ss.decryptString(buf);
    }
    if (obj.v === 2) {
      const key = localKey(dataDir);
      const iv = buf.subarray(0, 12);
      const tag = buf.subarray(12, 28);
      const data = buf.subarray(28);
      const decipher = crypto.createDecipheriv('aes-256-gcm', key, iv);
      decipher.setAuthTag(tag);
      return Buffer.concat([decipher.update(data), decipher.final()]).toString('utf8');
    }
  } catch {}
  return '';
}

module.exports = { encryptKey, decryptKey };
