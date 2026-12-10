// Houses this wallet runs (v0.4.6): Home's attest reminder and the opt-in automatic attests (src-tauri/src/house_watch.rs).
import { tauriInvoke } from "./api";

/** A house this wallet runs that is suspended or stressed (house_watch.rs). `deadline`: a suspended house's, the first
 *  block at which it has failed unless it attested before (0 for a stressed one); `left`: the blocks before it. */
export type HouseDue = { id: number; name: string; status: string; deadline: number; left: number; last: number };
export type HousesDue = { height: number; houses: HouseDue[]; auto_within: number; auto_here: boolean };

export const housesDue = () => tauriInvoke("houses_due") as Promise<HousesDue>;
export const autoAttestOn = (passphrase: string) => tauriInvoke("auto_attest_on", { passphrase }) as Promise<boolean>;
export const autoAttestOff = () => tauriInvoke("auto_attest_off") as Promise<boolean>;
