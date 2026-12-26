/// <reference types="vite/client" />

declare module "virtual:domain-plugins" {
  import type { DomainPlugin } from "./sdk/domainPlugin";
  export interface DomainPluginLoader {
    id: string;
    load: () => Promise<DomainPlugin>;
  }
  export const domainPluginLoaders: readonly DomainPluginLoader[];
}
