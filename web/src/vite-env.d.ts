/// <reference types="vite/client" />

declare module "virtual:domain-plugins" {
  import type { DomainPlugin } from "./sdk/domainPlugin";
  export const enabledDomainPlugins: readonly DomainPlugin[];
}
