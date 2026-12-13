/**
 * Organizations (`crates/server/src/admin/orgs.rs`): the platform's view
 * of every one under `/orgs`, and an organization admin's of the ones
 * they run under `/portal/orgs`.
 */

import { queryOptions } from "@tanstack/react-query"

import { api } from "./client"
import { changes, keys } from "./keys"
import { pages } from "./logs"
import type {
  AddOrgAdminRequest,
  AuditEntryView,
  CreateOrgRequest,
  CreateOrgTeamRequest,
  Org,
  OrgAdmin,
  OrgTeam,
  UpdateOrgRequest,
} from "./types"

/** Whose view: the platform's, or an organization admin's. */
export type OrgSide = "platform" | "portal"

const base = (side: OrgSide) => (side === "platform" ? "/orgs" : "/portal/orgs")

export const orgsQuery = (side: OrgSide) =>
  queryOptions({
    queryKey: side === "platform" ? keys.orgs.all : keys.portal.orgs,
    queryFn: ({ signal }) => api<Org[]>(base(side), { signal }),
  })

export const orgTeamsQuery = (side: OrgSide, id: number) =>
  queryOptions({
    queryKey:
      side === "platform" ? keys.orgs.teams(id) : keys.portal.orgTeams(id),
    queryFn: ({ signal }) =>
      api<OrgTeam[]>(`${base(side)}/${id}/teams`, { signal }),
  })

export const orgAdminsQuery = (side: OrgSide, id: number) =>
  queryOptions({
    queryKey:
      side === "platform" ? keys.orgs.admins(id) : keys.portal.orgAdmins(id),
    queryFn: ({ signal }) =>
      api<OrgAdmin[]>(`${base(side)}/${id}/admins`, { signal }),
  })

/** An organization's audit history, newest first. */
export const orgHistoryQuery = (id: number) =>
  pages<AuditEntryView>([...keys.orgs.all, id, "history"], "/audit", {
    type: "org",
    id,
  })

/** Organizations count their teams and admins; accounts show theirs. */
const changed = [keys.orgs.all, keys.portal.orgs, keys.users.all, keys.me]

export const createOrg = (body: CreateOrgRequest) =>
  changes(api<Org>("/orgs", { method: "POST", body }), ...changed)

export const updateOrg = (id: number, body: UpdateOrgRequest) =>
  changes(api<Org>(`/orgs/${id}`, { method: "PATCH", body }), ...changed)

/** Its teams leave it and stay. */
export const deleteOrg = (id: number) =>
  changes(api<void>(`/orgs/${id}`, { method: "DELETE" }), ...changed)

/** Puts a team in the organization, out of any other. */
export const addOrgTeam = (id: number, team: number) =>
  changes(
    api<void>(`/orgs/${id}/teams/${team}`, { method: "PUT" }),
    keys.orgs.teams(id),
    ...changed
  )

export const removeOrgTeam = (id: number, team: number) =>
  changes(
    api<void>(`/orgs/${id}/teams/${team}`, { method: "DELETE" }),
    keys.projects.all,
    keys.portal.account,
    ...changed
  )

export const addOrgAdmin = (id: number, body: AddOrgAdminRequest) =>
  changes(
    api<OrgAdmin>(`/orgs/${id}/admins`, { method: "POST", body }),
    keys.orgs.admins(id),
    ...changed
  )

export const removeOrgAdmin = (id: number, login: number) =>
  changes(
    api<void>(`/orgs/${id}/admins/${login}`, { method: "DELETE" }),
    keys.orgs.admins(id),
    ...changed
  )

/** A new team in an organization one runs. */
export const createOrgTeam = (id: number, body: CreateOrgTeamRequest) =>
  changes(
    api<OrgTeam>(`/portal/orgs/${id}/teams`, { method: "POST", body }),
    keys.portal.orgTeams(id),
    ...changed
  )
