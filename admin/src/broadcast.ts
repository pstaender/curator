// The logos of the built-in TV channels and radio stations (assets/broadcast/logos).
import { CHANNELS } from "./channels";

/** The logo files (repo: assets/broadcast/logos; installed: <prefix>/assets/broadcast/logos). */
const LOGO_DIR = new URL("../../assets/broadcast/logos/", import.meta.url);

/** A channel's logo (PNG), only for ids of the list. */
export async function readChannelLogo(kind: string, id: string): Promise<Uint8Array | null> {
  if (kind !== "tv" && kind !== "radio") return null;
  if (!CHANNELS[kind].some((c) => c.id === id)) return null;
  const file = Bun.file(new URL(`${kind}/${id}.png`, LOGO_DIR));
  return (await file.exists()) ? new Uint8Array(await file.arrayBuffer()) : null;
}
