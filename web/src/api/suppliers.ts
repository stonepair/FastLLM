/** Upstream suppliers: `crates/server/src/admin/suppliers.rs`. */

import { keepPreviousData, queryOptions } from "@tanstack/react-query"

import { api } from "./client"
import { changes, keys } from "./keys"
import type {
  CreateSupplierRequest,
  Supplier,
  SupplierGroup,
  SupplierUpstreams,
  SyncRequest,
  SyncResult,
  UpdateSupplierRequest,
} from "./types"

export const suppliersQuery = queryOptions({
  queryKey: keys.suppliers.all,
  queryFn: ({ signal }) => api<Supplier[]>("/suppliers", { signal }),
})

/** The groups supplier `id` shares with this site, read from it now. */
export const supplierGroupsQuery = (id: number) =>
  queryOptions({
    queryKey: keys.suppliers.groups(id),
    queryFn: ({ signal }) =>
      api<SupplierGroup[]>(`/suppliers/${id}/groups`, { signal }),
    staleTime: 0,
    retry: false,
  })

/** A page of one of supplier `id`'s groups, without keys. */
export const supplierUpstreamsQuery = (
  id: number,
  group: string,
  q: string,
  offset: number,
  limit: number
) =>
  queryOptions({
    queryKey: keys.suppliers.upstreams(id, group, q, offset, limit),
    queryFn: ({ signal }) => {
      const p = new URLSearchParams({
        offset: String(offset),
        limit: String(limit),
      })
      if (q) p.set("q", q)
      return api<SupplierUpstreams>(
        `/suppliers/${id}/groups/${encodeURIComponent(group)}/upstreams?${p}`,
        { signal }
      )
    },
    placeholderData: keepPreviousData,
    retry: false,
  })

export const createSupplier = (body: CreateSupplierRequest) =>
  changes(
    api<Supplier>("/suppliers", { method: "POST", body }),
    keys.suppliers.all
  )

export const updateSupplier = (id: number, body: UpdateSupplierRequest) =>
  changes(
    api<Supplier>(`/suppliers/${id}`, { method: "PATCH", body }),
    keys.suppliers.all
  )

export const deleteSupplier = (id: number) =>
  changes(
    api<void>(`/suppliers/${id}`, { method: "DELETE" }),
    keys.suppliers.all,
    keys.upstreams.all
  )

/** Brings upstreams from supplier `id` here. */
export const syncFromSupplier = (id: number, body: SyncRequest) =>
  changes(
    api<SyncResult>(`/suppliers/${id}/sync`, { method: "POST", body }),
    keys.suppliers.all,
    keys.upstreams.all,
    keys.groups.all
  )
