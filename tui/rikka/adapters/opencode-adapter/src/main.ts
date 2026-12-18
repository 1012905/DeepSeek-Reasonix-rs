// 最先执行：客户端在 Node 20 上缺 Promise.withResolvers
import "./polyfill.js";
import { createInterface } from "node:readline";
import { Adapter } from "./adapter.js";
import {
  ProtocolDecodeError,
  decode,
  errorCode,
  errorResponse,
  type Message,
  type ProtocolWriter,
} from "./protocol/index.js";

const log = (message: string): void => {
  process.stderr.write(`[opencode-adapter] ${message}\n`);
};

class StdoutWriter implements ProtocolWriter {
  private tail = Promise.resolve();

  send(message: Message): void {
    let line: string;
    try {
      line = `${JSON.stringify(message)}\n`;
    } catch (error) {
      log(`cannot encode protocol message: ${String(error)}`);
      return;
    }
    this.tail = this.tail.then(() => this.write(line)).catch((error) => {
      log(`stdout write failed: ${String(error)}`);
    });
  }

  async flush(): Promise<void> {
    await this.tail;
  }

  private write(line: string): Promise<void> {
    return new Promise((resolve) => {
      if (process.stdout.write(line)) {
        resolve();
      } else {
        process.stdout.once("drain", resolve);
      }
    });
  }
}

async function main(): Promise<number> {
  const writer = new StdoutWriter();
  const input = createInterface({ input: process.stdin, crlfDelay: Infinity, terminal: false });
  const stop = (): void => {
    input.close();
  };
  const adapter = new Adapter(writer, log, stop);
  process.on("SIGINT", stop);
  process.on("SIGTERM", stop);
  process.stdout.on("error", (error) => {
    if ((error as NodeJS.ErrnoException).code === "EPIPE") process.exit(0);
    log(`stdout error: ${String(error)}`);
  });

  let chain = Promise.resolve();
  for await (const raw of input) {
    const line = raw.trim();
    if (line.length === 0) continue;
    chain = chain.then(async () => {
      let message: Message;
      try {
        message = decode(line);
      } catch (error) {
        const text = error instanceof ProtocolDecodeError ? error.message : String(error);
        writer.send(errorResponse(null, errorCode.PARSE_ERROR, text));
        return;
      }
      if ("method" in message && "id" in message) {
        await adapter.handleRequest(message);
        if (adapter.isClosed) stop();
      }
    });
  }

  await chain;
  await adapter.close();
  await writer.flush();
  return adapter.code;
}

main()
  .then((code) => process.exit(code))
  .catch((error) => {
    log(`fatal: ${String(error)}`);
    process.exit(1);
  });
