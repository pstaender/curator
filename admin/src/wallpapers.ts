// Home screen wallpapers uploaded in the admin panel:
// $XDG_DATA_HOME/curator/wallpapers/<32 random hex>.<jpg|png|webp|avif>. Data, not cache:
// a cleared cache must not take the wallpaper away. The type comes from the magic bytes
// only, never from what the browser says.

import { randomBytes, randomUUID } from "node:crypto";
import { link, mkdir, open, readdir, readFile, rm, stat } from "node:fs/promises";
import { homedir } from "node:os";
import { join } from "node:path";
import { TILE_IMAGE_NAME, WALLPAPER_NAME, type Config } from "./config";

export const MAX_WALLPAPER_BYTES = 10 * 1024 * 1024;
/** An upload is only in the settings after saving them; give that time. */
const UNUSED_FOR_MS = 24 * 3600 * 1000;

export type WallpaperType = "jpg" | "png" | "webp" | "avif";

export const WALLPAPER_CONTENT_TYPES: Record<WallpaperType, string> = {
  jpg: "image/jpeg",
  png: "image/png",
  webp: "image/webp",
  avif: "image/avif",
};

export function defaultWallpaperDir(env = process.env): string {
  const data = env.XDG_DATA_HOME || join(homedir(), ".local", "share");
  return join(data, "curator", "wallpapers");
}

/** Program and emulator tile pictures: $XDG_DATA_HOME/curator/images/, stored the same way (no AVIF). */
export function defaultTileImageDir(env = process.env): string {
  const data = env.XDG_DATA_HOME || join(homedir(), ".local", "share");
  return join(data, "curator", "images");
}

export const TILE_IMAGE_TYPES: readonly WallpaperType[] = ["jpg", "png", "webp"];
const ALL_TYPES: readonly WallpaperType[] = ["jpg", "png", "webp", "avif"];

const ascii = (bytes: Uint8Array, from: number, to: number) => String.fromCharCode(...bytes.subarray(from, to));

/** The picture type by its first bytes, or null. */
export function detectWallpaperType(bytes: Uint8Array): WallpaperType | null {
  if (bytes.length >= 3 && bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) return "jpg";
  const png = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
  if (bytes.length >= 8 && png.every((b, i) => bytes[i] === b)) return "png";
  if (bytes.length >= 12 && ascii(bytes, 0, 4) === "RIFF" && ascii(bytes, 8, 12) === "WEBP") return "webp";
  // ISO BMFF: box size (big endian) + "ftyp" + major brand + minor version + compatible brands.
  if (bytes.length >= 12 && ascii(bytes, 4, 8) === "ftyp") {
    const size = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength).getUint32(0);
    const brands = [ascii(bytes, 8, 12)];
    const end = Math.min(size, bytes.length);
    for (let at = 16; at + 4 <= end; at += 4) brands.push(ascii(bytes, at, at + 4));
    if (size >= 16 && brands.some((b) => b === "avif" || b === "avis")) return "avif";
  }
  return null;
}

export class WallpaperError extends Error {
  constructor(message: string, readonly status: number) {
    super(message);
  }
}

/** Read a request body, refusing more than `limit` bytes (also without Content-Length). */
async function readLimited(body: ReadableStream<Uint8Array>, limit: number): Promise<Uint8Array> {
  const chunks: Uint8Array[] = [];
  let received = 0;
  for await (const chunk of body as unknown as AsyncIterable<Uint8Array>) {
    received += chunk.length;
    if (received > limit) throw new WallpaperError(`The picture is too big (at most ${limit / 1024 ** 2} MB).`, 413);
    chunks.push(chunk);
  }
  const all = new Uint8Array(received);
  let at = 0;
  for (const c of chunks) {
    all.set(c, at);
    at += c.length;
  }
  return all;
}

/** Store an uploaded wallpaper under a new random name (never over a file); returns the name. */
export async function storeWallpaper(
  dir: string,
  length: number,
  body: ReadableStream<Uint8Array> | null,
  allowed: readonly WallpaperType[] = ALL_TYPES,
): Promise<string> {
  if (Number.isFinite(length) && length > MAX_WALLPAPER_BYTES) {
    throw new WallpaperError(`The picture is too big (at most ${MAX_WALLPAPER_BYTES / 1024 ** 2} MB).`, 413);
  }
  if (!body) throw new WallpaperError("The file is empty.", 400);
  const bytes = await readLimited(body, MAX_WALLPAPER_BYTES);
  if (bytes.length === 0) throw new WallpaperError("The file is empty.", 400);
  const type = detectWallpaperType(bytes);
  if (!type || !allowed.includes(type)) {
    throw new WallpaperError(allowed.includes("avif") ? "This is not a JPEG, PNG, WebP or AVIF picture." : "This is not a JPEG, PNG or WebP picture.", 400);
  }
  await mkdir(dir, { recursive: true });
  const part = join(dir, `.${randomUUID()}.part`);
  const file = await open(part, "wx", 0o644);
  try {
    await file.writeFile(bytes);
    await file.sync();
  } finally {
    await file.close();
  }
  try {
    for (;;) {
      const name = `${randomBytes(16).toString("hex")}.${type}`;
      try {
        // link() fails if the name exists: never overwrites (rename would).
        await link(part, join(dir, name));
        return name;
      } catch (e) {
        if ((e as NodeJS.ErrnoException).code !== "EEXIST") throw e;
      }
    }
  } finally {
    await rm(part, { force: true });
  }
}

/** A stored wallpaper for the preview, or null (only names like ours). */
export async function readWallpaper(dir: string, name: string, pattern = WALLPAPER_NAME): Promise<{ bytes: Buffer; type: string } | null> {
  if (!pattern.test(name)) return null;
  const extension = name.slice(name.lastIndexOf(".") + 1) as WallpaperType;
  try {
    const path = join(dir, name);
    if (!(await stat(path)).isFile()) return null;
    return { bytes: await readFile(path), type: WALLPAPER_CONTENT_TYPES[extension] };
  } catch {
    return null;
  }
}

/** Remove wallpapers no home screen uses any more (only names like ours, not fresh ones). */
export async function pruneWallpapers(dir: string, config: Config, now = Date.now()): Promise<number> {
  const used = new Set(config.home_screens.map((s) => s.home.wallpaper).filter((w): w is string => w !== null));
  return pruneUnused(dir, used, WALLPAPER_NAME, now);
}

/** Remove tile pictures no program or emulator uses any more (like pruneWallpapers). */
export async function pruneTileImages(dir: string, config: Config, now = Date.now()): Promise<number> {
  const used = new Set(config.home_screens.flatMap((s) => [...s.programs, ...s.emulators].flatMap((item) => (item.image ? [item.image] : []))));
  return pruneUnused(dir, used, TILE_IMAGE_NAME, now);
}

async function pruneUnused(dir: string, used: Set<string>, pattern: RegExp, now: number): Promise<number> {
  let removed = 0;
  const names = await readdir(dir).catch(() => [] as string[]);
  for (const name of names) {
    if (!pattern.test(name) || used.has(name)) continue;
    const path = join(dir, name);
    const info = await stat(path).catch(() => null);
    if (!info?.isFile() || now - info.mtimeMs < UNUSED_FOR_MS) continue;
    await rm(path, { force: true });
    removed++;
  }
  return removed;
}
