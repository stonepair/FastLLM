/**
 * Projects (`crates/server/src/admin/projects.rs`): every one for the
 * platform under `/projects`; in the portal under `/portal/projects`, the
 * projects of the organizations one runs (which one manages) and those
 * given to one's teams (which one sees).
 */

import { queryOptions } from "@tanstack/react-query"

import { api } from "./client"
import { changes, keys } from "./keys"
import { pages } from "./logs"
import type {
  ApiKey,
  AuditEntryView,
  CreateProjectRequest,
  Project,
  UpdateProjectRequest,
  UsageReportView,
} from "./types"

/** Whose view: the platform's, or the portal's. */
export type ProjectSide = "platform" | "portal"

const base = (side: ProjectSide) =>
  side === "platform" ? "/projects" : "/portal/projects"

export const projectsQuery = (side: ProjectSide) =>
  queryOptions({
    queryKey: keys.projects.list(side),
    queryFn: ({ signal }) => api<Project[]>(base(side), { signal }),
  })

export const projectQuery = (side: ProjectSide, id: number) =>
  queryOptions({
    queryKey: keys.projects.one(side, id),
    queryFn: ({ signal }) => api<Project>(`${base(side)}/${id}`, { signal }),
  })

/** Per model and per day over the last `hours`, from the request logs. */
export const projectUsageQuery = (
  side: ProjectSide,
  id: number,
  hours: number
) =>
  queryOptions({
    queryKey: keys.projects.usage(side, id, hours),
    queryFn: ({ signal }) =>
      api<UsageReportView>(`${base(side)}/${id}/usage`, {
        query: { hours },
        signal,
      }),
  })

export const projectApiKeysQuery = (side: ProjectSide, id: number) =>
  queryOptions({
    queryKey: keys.projects.apiKeys(side, id),
    queryFn: ({ signal }) =>
      api<ApiKey[]>(`${base(side)}/${id}/api-keys`, { signal }),
  })

/** Its audit history, newest first; the platform's view only. */
export const projectHistoryQuery = (id: number) =>
  pages<AuditEntryView>(keys.projects.history(id), "/audit", {
    type: "project",
    id,
  })

export const createProject = (side: ProjectSide, body: CreateProjectRequest) =>
  changes(api<Project>(base(side), { method: "POST", body }), keys.projects.all)

export const createTeamProject = (
  account: number,
  body: Pick<CreateProjectRequest, "name" | "description" | "quota"> & {
    org_name?: string
  }
) =>
  changes(
    api<Project>("/portal/team/projects", { method: "POST", account, body }),
    keys.projects.all,
    keys.orgs.all,
    keys.portal.orgs,
    keys.portal.account,
    keys.users.all,
    keys.me
  )

export const updateProject = (
  side: ProjectSide,
  id: number,
  body: UpdateProjectRequest
) =>
  changes(
    api<Project>(`${base(side)}/${id}`, { method: "PATCH", body }),
    keys.projects.all
  )

/** Refused while it has API keys: disable it instead. */
export const deleteProject = (side: ProjectSide, id: number) =>
  changes(
    api<void>(`${base(side)}/${id}`, { method: "DELETE" }),
    keys.projects.all
  )

export const setProjectTeam = (
  side: ProjectSide,
  id: number,
  team: number,
  on: boolean
) =>
  changes(
    api<void>(`${base(side)}/${id}/teams/${team}`, {
      method: on ? "PUT" : "DELETE",
    }),
    keys.projects.all
  )
