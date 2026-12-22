import crypto from "node:crypto";
import net from "node:net";

const WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

function encodeClientFrame(opcode, payload) {
  const data = Buffer.isBuffer(payload) ? payload : Buffer.from(payload || "");
  const mask = crypto.randomBytes(4);
  let header;
  if (data.length < 126) {
    header = Buffer.from([0x80 | opcode, 0x80 | data.length]);
  } else if (data.length < 65536) {
    header = Buffer.alloc(4);
    header[0] = 0x80 | opcode;
    header[1] = 0x80 | 126;
    header.writeUInt16BE(data.length, 2);
  } else {
    header = Buffer.alloc(10);
    header[0] = 0x80 | opcode;
    header[1] = 0x80 | 127;
    header.writeBigUInt64BE(BigInt(data.length), 2);
  }
  const masked = Buffer.alloc(data.length);
  for (let i = 0; i < data.length; i += 1) {
    masked[i] = data[i] ^ mask[i % 4];
  }
  return Buffer.concat([header, mask, masked]);
}

class WebSocketClient {
  constructor(wsUrl) {
    const parsed = new URL(wsUrl);
    if (parsed.protocol !== "ws:") {
      throw new Error(`Only ws:// CDP endpoints are supported, got ${wsUrl}`);
    }
    this.host = parsed.hostname;
    this.port = Number(parsed.port || 80);
    this.path = `${parsed.pathname}${parsed.search}`;
    this.socket = null;
    this.buffer = Buffer.alloc(0);
    this.upgraded = false;
    this.closed = false;
    this.fragments = [];
    this.fragmentOpcode = null;
    this.onMessage = () => {};
    this.onClose = () => {};
    this.onError = () => {};
  }

  connect() {
    return new Promise((resolve, reject) => {
      let settled = false;
      const key = crypto.randomBytes(16).toString("base64");
      const expectedAccept = crypto
        .createHash("sha1")
        .update(`${key}${WS_GUID}`)
        .digest("base64");
      const socket = net.connect({ host: this.host, port: this.port });
      this.socket = socket;
      socket.setNoDelay(true);

      const fail = (error) => {
        if (!settled) {
          settled = true;
          reject(error);
        }
        this.onError(error);
        this.destroy();
      };

      socket.once("connect", () => {
        const headers = [
          `GET ${this.path} HTTP/1.1`,
          `Host: ${this.host}:${this.port}`,
          "Upgrade: websocket",
          "Connection: Upgrade",
          `Sec-WebSocket-Key: ${key}`,
          "Sec-WebSocket-Version: 13",
          "",
          "",
        ].join("\r\n");
        socket.write(headers);
      });

      socket.on("data", (chunk) => {
        this.buffer = Buffer.concat([this.buffer, chunk]);
        if (!this.upgraded) {
          const end = this.buffer.indexOf("\r\n\r\n");
          if (end === -1) return;
          const headerText = this.buffer.subarray(0, end).toString("latin1");
          this.buffer = this.buffer.subarray(end + 4);
          const lines = headerText.split("\r\n");
          if (!/^HTTP\/1\.1 101\b/.test(lines[0] || "")) {
            fail(new Error(`CDP WebSocket upgrade failed: ${lines[0] || "no status"}`));
            return;
          }
          const headersMap = new Map();
          for (const line of lines.slice(1)) {
            const idx = line.indexOf(":");
            if (idx > 0) {
              headersMap.set(
                line.slice(0, idx).trim().toLowerCase(),
                line.slice(idx + 1).trim(),
              );
            }
          }
          if (headersMap.get("sec-websocket-accept") !== expectedAccept) {
            fail(new Error("CDP WebSocket handshake returned an invalid accept key"));
            return;
          }
          this.upgraded = true;
          settled = true;
          resolve();
          this._drain();
          return;
        }
        this._drain();
      });

      socket.on("error", fail);
      socket.on("close", () => {
        const wasClosed = this.closed;
        this.closed = true;
        if (!settled) {
          settled = true;
          reject(new Error("CDP WebSocket closed before upgrade"));
        }
        if (!wasClosed) {
          this.onClose();
        }
      });
    });
  }

  _drain() {
    while (this.buffer.length >= 2) {
      const b0 = this.buffer[0];
      const b1 = this.buffer[1];
      const fin = (b0 & 0x80) !== 0;
      const opcode = b0 & 0x0f;
      const masked = (b1 & 0x80) !== 0;
      let length = b1 & 0x7f;
      let offset = 2;
      if (length === 126) {
        if (this.buffer.length < 4) return;
        length = this.buffer.readUInt16BE(2);
        offset = 4;
      } else if (length === 127) {
        if (this.buffer.length < 10) return;
        const bigLength = this.buffer.readBigUInt64BE(2);
        if (bigLength > BigInt(Number.MAX_SAFE_INTEGER)) {
          this.onError(new Error("WebSocket frame is too large"));
          this.destroy();
          return;
        }
        length = Number(bigLength);
        offset = 10;
      }
      let mask = null;
      if (masked) {
        if (this.buffer.length < offset + 4) return;
        mask = this.buffer.subarray(offset, offset + 4);
        offset += 4;
      }
      if (this.buffer.length < offset + length) return;
      let payload = Buffer.from(this.buffer.subarray(offset, offset + length));
      if (mask) {
        for (let i = 0; i < payload.length; i += 1) {
          payload[i] ^= mask[i % 4];
        }
      }
      this.buffer = this.buffer.subarray(offset + length);
      this._handleFrame(fin, opcode, payload);
    }
  }

  _handleFrame(fin, opcode, payload) {
    if (opcode === 0x8) {
      this.closed = true;
      this.socket?.end();
      this.onClose();
      return;
    }
    if (opcode === 0x9) {
      this._sendRaw(0xa, payload);
      return;
    }
    if (opcode === 0xa) return;
    if (opcode === 0x1 || opcode === 0x2) {
      if (fin) {
        this.fragmentOpcode = null;
        this.fragments = [];
        this._deliver(opcode, payload);
      } else {
        this.fragmentOpcode = opcode;
        this.fragments = [payload];
      }
      return;
    }
    if (opcode === 0x0) {
      if (!this.fragmentOpcode) return;
      this.fragments.push(payload);
      if (fin) {
        const whole = Buffer.concat(this.fragments);
        const original = this.fragmentOpcode;
        this.fragmentOpcode = null;
        this.fragments = [];
        this._deliver(original, whole);
      }
    }
  }

  _deliver(opcode, payload) {
    if (opcode !== 0x1) return;
    try {
      this.onMessage(payload.toString("utf8"));
    } catch (error) {
      this.onError(error);
    }
  }

  _sendRaw(opcode, payload) {
    if (!this.socket || this.socket.destroyed) {
      throw new Error("CDP WebSocket is not connected");
    }
    this.socket.write(encodeClientFrame(opcode, payload));
  }

  send(text) {
    this._sendRaw(0x1, Buffer.from(text, "utf8"));
  }

  close() {
    if (this.closed) return;
    this.closed = true;
    try {
      if (this.socket && !this.socket.destroyed) {
        this.socket.write(encodeClientFrame(0x8, Buffer.alloc(0)));
        this.socket.end();
      }
    } catch {
      // The socket may already be gone.
    }
    setTimeout(() => this.destroy(), 100).unref();
  }

  destroy() {
    this.closed = true;
    try {
      this.socket?.destroy();
    } catch {
      // Ignore socket teardown errors.
    }
  }
}

export async function connectCdp(wsUrl) {
  const socket = new WebSocketClient(wsUrl);
  await socket.connect();
  let nextId = 1;
  const pending = new Map();
  const eventListeners = new Set();

  const rejectAll = (error) => {
    for (const { reject, timer } of pending.values()) {
      clearTimeout(timer);
      reject(error);
    }
    pending.clear();
  };

  socket.onClose = () => rejectAll(new Error("CDP connection closed"));
  socket.onError = (error) => {
    if (!socket.upgraded) return;
    rejectAll(error);
  };
  socket.onMessage = (text) => {
    let message;
    try {
      message = JSON.parse(text);
    } catch {
      return;
    }
    if (message.id) {
      const entry = pending.get(message.id);
      if (!entry) return;
      pending.delete(message.id);
      clearTimeout(entry.timer);
      if (message.error) {
        entry.reject(
          new Error(
            `CDP ${entry.method} failed: ${message.error.message || JSON.stringify(message.error)}`,
          ),
        );
      } else {
        entry.resolve(message.result || {});
      }
      return;
    }
    for (const listener of eventListeners) {
      try {
        listener(message);
      } catch {
        // Listener errors must not break the CDP receive loop.
      }
    }
  };

  const send = (method, params = {}, sessionId = undefined, timeoutMs = 30000) => {
    const id = nextId;
    nextId += 1;
    const payload = { id, method, params };
    if (sessionId) payload.sessionId = sessionId;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        pending.delete(id);
        reject(new Error(`CDP ${method} timed out after ${timeoutMs}ms`));
      }, timeoutMs);
      timer.unref?.();
      pending.set(id, { resolve, reject, timer, method });
      try {
        socket.send(JSON.stringify(payload));
      } catch (error) {
        pending.delete(id);
        clearTimeout(timer);
        reject(error);
      }
    });
  };

  return {
    close: () => socket.close(),
    onEvent: (listener) => {
      eventListeners.add(listener);
      return () => eventListeners.delete(listener);
    },
    send,
  };
}

function waitForEvent(cdp, method, sessionId, timeoutMs = 30000) {
  return new Promise((resolve, reject) => {
    let off = () => {};
    const timer = setTimeout(() => {
      off();
      reject(new Error(`Timed out waiting for CDP event ${method}`));
    }, timeoutMs);
    timer.unref?.();
    off = cdp.onEvent((message) => {
      if (message.method !== method) return;
      if (sessionId && message.sessionId !== sessionId) return;
      clearTimeout(timer);
      off();
      resolve(message.params || {});
    });
  });
}

const KEY_SPECS = {
  Enter: { key: "Enter", code: "Enter", vk: 13, text: "\r" },
  " ": { key: " ", code: "Space", vk: 32, text: " " },
  Space: { key: " ", code: "Space", vk: 32, text: " " },
  Escape: { key: "Escape", code: "Escape", vk: 27 },
  Tab: { key: "Tab", code: "Tab", vk: 9 },
  k: { key: "k", code: "KeyK", vk: 75, text: "k" },
  K: { key: "K", code: "KeyK", vk: 75, text: "K" },
};

export async function openPage(browserOrWsUrl, options = {}) {
  const wsUrl = typeof browserOrWsUrl === "string"
    ? browserOrWsUrl
    : browserOrWsUrl.wsUrl;
  const url = options.url || "about:blank";
  const initScripts = options.initScripts || [];
  const timeoutMs = options.timeoutMs || 30000;
  const viewport = options.viewport || { width: 1440, height: 1000 };
  const cdp = await connectCdp(wsUrl);
  let targetId = null;
  let sessionId = null;
  let closed = false;
  const errors = [];
  const consoleErrors = [];
  let offEvents = () => {};

  const evaluate = async (expression) => {
    const response = await cdp.send(
      "Runtime.evaluate",
      {
        awaitPromise: true,
        expression,
        includeCommandLineAPI: true,
        returnByValue: true,
        userGesture: true,
      },
      sessionId,
      timeoutMs,
    );
    if (response.exceptionDetails) {
      const details = response.exceptionDetails;
      const description = details.exception?.description
        || details.exception?.value
        || details.text
        || "Runtime.evaluate failed";
      throw new Error(String(description));
    }
    const result = response.result;
    if (result?.subtype === "error") {
      throw new Error(result.description || "Evaluation returned an error object");
    }
    return result?.value;
  };

  const waitFor = async (expression, waitOptions = {}) => {
    const limit = waitOptions.timeout || 12000;
    const interval = waitOptions.interval || 50;
    const deadline = Date.now() + limit;
    let lastError = null;
    while (Date.now() < deadline) {
      try {
        if (await evaluate(`Boolean(${expression})`)) return true;
        lastError = null;
      } catch (error) {
        lastError = error;
      }
      await new Promise((resolve) => setTimeout(resolve, interval));
    }
    const suffix = lastError ? ` (${lastError.message})` : "";
    throw new Error(`Timed out waiting for expression: ${expression}${suffix}`);
  };

  const navigate = async (nextUrl, timeout = timeoutMs) => {
    const loaded = waitForEvent(cdp, "Page.loadEventFired", sessionId, timeout);
    const result = await cdp.send("Page.navigate", { url: nextUrl }, sessionId, timeout);
    if (result.errorText) {
      throw new Error(`Navigation failed for ${nextUrl}: ${result.errorText}`);
    }
    await loaded;
  };

  try {
    const created = await cdp.send("Target.createTarget", { url: "about:blank" });
    targetId = created.targetId;
    const attached = await cdp.send("Target.attachToTarget", {
      flatten: true,
      targetId,
    });
    sessionId = attached.sessionId;
    if (!sessionId) throw new Error("Target.attachToTarget did not return a sessionId");

    await cdp.send("Page.enable", {}, sessionId);
    await cdp.send("Runtime.enable", {}, sessionId);
    await cdp.send(
      "Emulation.setDeviceMetricsOverride",
      {
        deviceScaleFactor: 1,
        height: viewport.height,
        mobile: false,
        width: viewport.width,
      },
      sessionId,
    );
    for (const source of initScripts) {
      await cdp.send("Page.addScriptToEvaluateOnNewDocument", { source }, sessionId);
    }
    offEvents = cdp.onEvent((message) => {
      if (message.sessionId !== sessionId) return;
      if (message.method === "Runtime.exceptionThrown") {
        const details = message.params?.exceptionDetails || {};
        errors.push(
          details.exception?.description
            || details.text
            || "Uncaught page exception",
        );
      } else if (
        message.method === "Runtime.consoleAPICalled"
        && message.params?.type === "error"
      ) {
        consoleErrors.push(
          (message.params.args || [])
            .map((arg) => arg.value ?? arg.description ?? "")
            .join(" "),
        );
      }
    });
    await navigate(url);

    const page = {
      cdp,
      consoleErrors,
      errors,
      sessionId,
      targetId,
      async activeElement() {
        return evaluate(`(() => {
          const el = document.activeElement;
          if (!el) return null;
          return {
            id: el.id || "",
            action: el.dataset && el.dataset.action ? el.dataset.action : "",
            tag: (el.tagName || "").toLowerCase(),
            text: String(el.textContent || "").trim().slice(0, 120),
          };
        })()`);
      },
      async click(selector) {
        const result = await evaluate(`(() => {
          const el = document.querySelector(${JSON.stringify(selector)});
          if (!el) throw new Error("Element not found: " + ${JSON.stringify(selector)});
          el.scrollIntoView({ block: "center", inline: "nearest" });
          el.focus();
          el.click();
          return {
            id: el.id || "",
            tag: (el.tagName || "").toLowerCase(),
            text: String(el.textContent || "").trim().slice(0, 120)
          };
        })()`);
        return result;
      },
      async clickContaining(selector, text) {
        return evaluate(`(() => {
          const nodes = [...document.querySelectorAll(${JSON.stringify(selector)})];
          const el = nodes.find((node) => String(node.textContent || "").includes(${JSON.stringify(text)}));
          if (!el) throw new Error("Element containing text not found: " + ${JSON.stringify(text)});
          el.scrollIntoView({ block: "center", inline: "nearest" });
          el.focus();
          el.click();
          return true;
        })()`);
      },
      async close() {
        if (closed) return;
        closed = true;
        offEvents();
        try {
          if (targetId) await cdp.send("Target.closeTarget", { targetId });
        } catch {
          // Target may already be closed.
        }
        cdp.close();
      },
      evaluate,
      async focus(selector) {
        return evaluate(`(() => {
          const el = document.querySelector(${JSON.stringify(selector)});
          if (!el) throw new Error("Element not found: " + ${JSON.stringify(selector)});
          el.focus();
          return true;
        })()`);
      },
      async html(selector) {
        return evaluate(
          `document.querySelector(${JSON.stringify(selector)})?.innerHTML || ""`,
        );
      },
      async press(key, pressOptions = {}) {
        const spec = KEY_SPECS[key];
        if (!spec) throw new Error(`Unsupported test key: ${key}`);
        const modifiers = pressOptions.modifiers || 0;
        const base = {
          code: spec.code,
          key: spec.key,
          modifiers,
          nativeVirtualKeyCode: spec.vk,
          windowsVirtualKeyCode: spec.vk,
        };
        const down = { ...base, type: "keyDown" };
        if (spec.text) {
          down.text = spec.text;
          down.unmodifiedText = spec.text;
        }
        await cdp.send(
          "Input.dispatchKeyEvent",
          down,
          sessionId,
        );
        await cdp.send(
          "Input.dispatchKeyEvent",
          { ...base, type: "keyUp" },
          sessionId,
        );
      },
      async reload(timeout = timeoutMs) {
        const loaded = waitForEvent(cdp, "Page.loadEventFired", sessionId, timeout);
        await cdp.send("Page.reload", { ignoreCache: true }, sessionId, timeout);
        await loaded;
      },
      send: (method, params, sessionOverride) =>
        cdp.send(method, params, sessionOverride || sessionId),
      async text(selector) {
        return evaluate(
          `String(document.querySelector(${JSON.stringify(selector)})?.textContent || "").trim()`,
        );
      },
      async visible(selector) {
        return evaluate(`(() => {
          const el = document.querySelector(${JSON.stringify(selector)});
          if (!el) return false;
          if (el.hidden) return false;
          const style = getComputedStyle(el);
          return style.display !== "none"
            && style.visibility !== "hidden"
            && el.getClientRects().length > 0;
        })()`);
      },
      waitFor,
      async waitForText(selector, expected, waitOptions = {}) {
        const needle = JSON.stringify(String(expected));
        return waitFor(
          `String(document.querySelector(${JSON.stringify(selector)})?.textContent || "").includes(${needle})`,
          waitOptions,
        );
      },
    };
    return page;
  } catch (error) {
    try {
      if (targetId) await cdp.send("Target.closeTarget", { targetId });
    } catch {
      // Best effort cleanup.
    }
    cdp.close();
    throw error;
  }
}
