// User lookups used as a chunker fixture.
import { db } from "./db";
import type { Row } from "./db";

export interface User {
  id: string;
  name: string;
}

export type UserId = User["id"];

const CACHE = new Map<UserId, User>();

/** Fetch one user, cached. */
export const getUserById = async (id: UserId): Promise<User | undefined> => {
  if (CACHE.has(id)) return CACHE.get(id);
  const row: Row | undefined = await db.get("SELECT * FROM user WHERE id = ?", id);
  const user = row && { id: row.id, name: row.name };
  if (user) CACHE.set(id, user);
  return user;
};

export class UserService {
  constructor(private readonly prefix: string) {}

  label(user: User): string {
    return `${this.prefix}${user.name}`;
  }
}

export function clearCache(): void {
  CACHE.clear();
}

export default UserService;
