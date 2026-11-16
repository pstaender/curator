// The built-in TV channels and radio stations (assets/broadcast/channels.json, also built
// into the media center: src/broadcast.rs); the logos: broadcast.ts.
import catalog from "../../assets/broadcast/channels.json";

export type ChannelKind = "tv" | "radio";

export interface Channel {
  id: string;
  name: string;
  /** For grouping in the list ("Nationwide", "WDR", …). */
  group: string;
  url: string;
  /** `#RRGGBB` behind the logo. */
  plate: string;
  logo_source: string;
}

export const CHANNELS: Record<ChannelKind, Channel[]> = catalog;

