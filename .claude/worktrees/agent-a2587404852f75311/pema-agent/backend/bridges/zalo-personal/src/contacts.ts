import { contactKey } from './crypto.js';
import type { Logger } from './log.js';
import type { PersistedState } from './store.js';

const FRIEND_CACHE_TTL_MS = 5 * 60 * 1000;
const MAX_KNOWN_CONTACTS = 20000;

export interface ContactBookDeps {
  state: PersistedState;
  key: Buffer;
  saveState: () => Promise<void>;
  /** Returns the Zalo ids of the account's friends. Only called when the cache is stale. */
  listFriendIds: () => Promise<string[]>;
  now: () => number;
  log: Logger;
}

/**
 * Who the account may write to: people who have messaged it before, or friends. Prior inbound
 * contacts are stored only as keyed hashes. The friend list is cached in memory and refreshed at
 * most every five minutes (and after a friend event), so a burst of sends does not hammer Zalo.
 */
export class ContactBook {
  private friends = new Set<string>();
  private fetchedAt = 0;
  private known: Set<string>;

  constructor(private readonly deps: ContactBookDeps) {
    this.known = new Set(deps.state.knownContacts);
  }

  async noteInbound(zaloId: string): Promise<void> {
    const hashed = contactKey(this.deps.key, zaloId);
    if (this.known.has(hashed)) return;
    this.known.add(hashed);
    this.deps.state.knownContacts = [...this.known].slice(-MAX_KNOWN_CONTACTS);
    await this.deps.saveState();
  }

  invalidateFriends(): void {
    this.fetchedAt = 0;
  }

  async isReachable(zaloId: string): Promise<boolean> {
    if (this.known.has(contactKey(this.deps.key, zaloId))) return true;
    if (this.friends.has(zaloId)) return true;
    if (this.deps.now() - this.fetchedAt < FRIEND_CACHE_TTL_MS) return false;
    await this.refreshFriends();
    return this.friends.has(zaloId);
  }

  private async refreshFriends(): Promise<void> {
    try {
      this.friends = new Set(await this.deps.listFriendIds());
      this.fetchedAt = this.deps.now();
    } catch (error) {
      // Fail closed: an unknown recipient stays unreachable when the friend list is unavailable.
      this.deps.log.warn('friend_list_failed', {
        error: error instanceof Error ? error.name : 'unknown',
      });
    }
  }
}
