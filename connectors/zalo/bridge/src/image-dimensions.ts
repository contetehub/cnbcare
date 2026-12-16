/**
 * Minimal pure-TypeScript image dimension reader for PNG, JPEG, and WEBP buffers.
 *
 * `zca-js` 2.1.2 `uploadAttachment.js` reads `source.metadata.width` and `source.metadata.height`
 * directly for `jpg | jpeg | png | webp` when `source` is a Buffer object (without invoking
 * `getImageMetaData`), while other file extensions only require `totalSize`.
 */

export type ImageDimensions = { width: number; height: number };

const FALLBACK_DIMENSIONS: ImageDimensions = { width: 1280, height: 720 };

function isJpegSofMarker(marker: number): boolean {
  return (
    (marker >= 0xc0 && marker <= 0xc3) ||
    (marker >= 0xc5 && marker <= 0xc7) ||
    (marker >= 0xc9 && marker <= 0xcb) ||
    (marker >= 0xcd && marker <= 0xcf)
  );
}

function readPngDimensions(buf: Buffer): ImageDimensions | null {
  if (
    buf.length < 24 ||
    buf[0] !== 0x89 ||
    buf[1] !== 0x50 ||
    buf[2] !== 0x4e ||
    buf[3] !== 0x47 ||
    buf[4] !== 0x0d ||
    buf[5] !== 0x0a ||
    buf[6] !== 0x1a ||
    buf[7] !== 0x0a
  ) {
    return null;
  }
  return {
    width: buf.readUInt32BE(16),
    height: buf.readUInt32BE(20),
  };
}

function readJpegDimensions(buf: Buffer): ImageDimensions | null {
  if (buf.length < 4 || buf[0] !== 0xff || buf[1] !== 0xd8) {
    return null;
  }
  let offset = 2;
  while (offset + 1 < buf.length) {
    if (buf[offset] !== 0xff) break;
    while (offset + 1 < buf.length && buf[offset + 1] === 0xff) {
      offset += 1;
    }
    if (offset + 1 >= buf.length) break;
    const marker = buf[offset + 1]!;
    if (marker === 0xd9 || marker === 0xda) break;
    if (marker === 0x00 || marker === 0x01 || (marker >= 0xd0 && marker <= 0xd8)) {
      offset += 2;
      continue;
    }
    if (isJpegSofMarker(marker)) {
      if (offset + 9 <= buf.length) {
        return {
          height: buf.readUInt16BE(offset + 5),
          width: buf.readUInt16BE(offset + 7),
        };
      }
      break;
    }
    if (offset + 4 > buf.length) break;
    const segmentLength = buf.readUInt16BE(offset + 2);
    if (segmentLength < 2) break;
    offset += 2 + segmentLength;
  }
  return null;
}

function readWebpDimensions(buf: Buffer): ImageDimensions | null {
  if (
    buf.length < 30 ||
    buf.toString("ascii", 0, 4) !== "RIFF" ||
    buf.toString("ascii", 8, 12) !== "WEBP"
  ) {
    return null;
  }
  const chunk = buf.toString("ascii", 12, 16);
  if (chunk === "VP8X") {
    return {
      width: 1 + buf.readUIntLE(24, 3),
      height: 1 + buf.readUIntLE(27, 3),
    };
  }
  if (chunk === "VP8 ") {
    return {
      width: buf.readUInt16LE(26) & 0x3fff,
      height: buf.readUInt16LE(28) & 0x3fff,
    };
  }
  if (chunk === "VP8L") {
    const bits = buf.readUInt32LE(21);
    return {
      width: (bits & 0x3fff) + 1,
      height: ((bits >>> 14) & 0x3fff) + 1,
    };
  }
  return null;
}

function isValidDimensions(dims: ImageDimensions | null): dims is ImageDimensions {
  return dims !== null && dims.width > 0 && dims.height > 0;
}

/**
 * Reads image width and height from a PNG, JPEG, or WEBP buffer.
 * Falls back to `{ width: 1280, height: 720 }` when the header cannot be parsed.
 *
 * @param buf Raw image bytes.
 * @param ext File extension hint (e.g. `"png"`, `"jpg"`, `"jpeg"`, `"webp"`).
 * @returns Parsed positive image dimensions or fallback `{ width: 1280, height: 720 }`.
 */
export function readImageDimensions(buf: Buffer, ext: string): { width: number; height: number } {
  const normalized = ext.toLowerCase().replace(/^\./, "");
  let dims: ImageDimensions | null = null;
  if (normalized === "png") {
    dims = readPngDimensions(buf);
  } else if (normalized === "jpg" || normalized === "jpeg") {
    dims = readJpegDimensions(buf);
  } else if (normalized === "webp") {
    dims = readWebpDimensions(buf);
  }
  if (!isValidDimensions(dims)) {
    dims = readPngDimensions(buf) ?? readJpegDimensions(buf) ?? readWebpDimensions(buf);
  }
  return isValidDimensions(dims) ? dims : { ...FALLBACK_DIMENSIONS };
}
