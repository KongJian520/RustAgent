import { apiRequest } from "./client";
import type { CredentialInfo, SetCredentialRequest } from "./types";

function credentialPath(id: string): string {
  return `/api/credentials/${encodeURIComponent(id)}`;
}

export function describeCredential(
  id: string,
  signal?: AbortSignal,
): Promise<CredentialInfo> {
  return apiRequest<CredentialInfo>(credentialPath(id), { signal });
}

export function setCredential(
  id: string,
  input: SetCredentialRequest,
  signal?: AbortSignal,
): Promise<CredentialInfo> {
  return apiRequest<CredentialInfo>(credentialPath(id), {
    method: "PUT",
    body: input,
    signal,
  });
}

export function unsetCredential(
  id: string,
  signal?: AbortSignal,
): Promise<void> {
  return apiRequest<void>(credentialPath(id), {
    method: "DELETE",
    signal,
  });
}
