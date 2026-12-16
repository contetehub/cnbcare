/** The dashboard's SDK: it sets `window.__CONTETE_AGENT__` up before it loads this script. */
import type { Sdk } from "../../../web/ui/src/sdk";

const found = window.__CONTETE_AGENT__;
if (!found) throw new Error("The knowledge store pages run inside the CNB Agent dashboard");

export const sdk: Sdk = found;
export const { api, ui } = found;
