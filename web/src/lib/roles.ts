/** The roles of a customer account's members, as the admin API names
 * them (`crates/core/src/access.rs`). */

/** A member's role in a customer account. */
export type CustomerRole = "owner" | "admin" | "member" | "viewer"

/** Every role, most powerful first. */
export const ROLES: CustomerRole[] = ["owner", "admin", "member", "viewer"]
