/**
 * Minimal structured logger. It only accepts a fixed set of non-sensitive scalar fields: no message
 * text, display names, cookies, tokens or Zalo ids ever pass through here. Callers pass counts,
 * state names, error codes and random job ids.
 */
export type LogFields = Record<string, string | number | boolean | null>;

export interface Logger {
  info(event: string, fields?: LogFields): void;
  warn(event: string, fields?: LogFields): void;
  error(event: string, fields?: LogFields): void;
}

function emit(stream: NodeJS.WriteStream, level: string, event: string, fields?: LogFields): void {
  stream.write(`${JSON.stringify({ ts: new Date().toISOString(), level, event, ...fields })}\n`);
}

export const stdLogger: Logger = {
  info: (event, fields) => {
    emit(process.stdout, 'info', event, fields);
  },
  warn: (event, fields) => {
    emit(process.stderr, 'warn', event, fields);
  },
  error: (event, fields) => {
    emit(process.stderr, 'error', event, fields);
  },
};

export const silentLogger: Logger = {
  info: () => undefined,
  warn: () => undefined,
  error: () => undefined,
};
