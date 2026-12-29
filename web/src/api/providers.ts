import { apiRequest } from "./client";
import type {
  CreateProviderRequest,
  DiscoverModelsRequest,
  DiscoverModelsResponse,
  ProviderListResponse,
  ProviderResponse,
  UpdateProviderRequest,
} from "./types";

function providerPath(id: string): string {
  return `/api/providers/${encodeURIComponent(id)}`;
}

export function listProviders(
  signal?: AbortSignal,
): Promise<ProviderListResponse> {
  return apiRequest<ProviderListResponse>("/api/providers", { signal });
}

export function getProvider(
  id: string,
  signal?: AbortSignal,
): Promise<ProviderResponse> {
  return apiRequest<ProviderResponse>(providerPath(id), { signal });
}

export function createProvider(
  input: CreateProviderRequest,
  signal?: AbortSignal,
): Promise<ProviderResponse> {
  return apiRequest<ProviderResponse>("/api/providers", {
    method: "POST",
    body: input,
    signal,
  });
}

export function updateProvider(
  id: string,
  input: UpdateProviderRequest,
  signal?: AbortSignal,
): Promise<ProviderResponse> {
  return apiRequest<ProviderResponse>(providerPath(id), {
    method: "PUT",
    body: input,
    signal,
  });
}

export function deleteProvider(
  id: string,
  signal?: AbortSignal,
): Promise<void> {
  return apiRequest<void>(providerPath(id), {
    method: "DELETE",
    signal,
  });
}

export function discoverModels(
  input: DiscoverModelsRequest,
  signal?: AbortSignal,
): Promise<DiscoverModelsResponse> {
  return apiRequest<DiscoverModelsResponse>("/api/providers/discover-models", {
    method: "POST",
    body: input,
    signal,
  });
}

export function discoverProviderModels(
  id: string,
  signal?: AbortSignal,
): Promise<DiscoverModelsResponse> {
  return apiRequest<DiscoverModelsResponse>(
    `${providerPath(id)}/discover-models`,
    {
      method: "POST",
      signal,
    },
  );
}
