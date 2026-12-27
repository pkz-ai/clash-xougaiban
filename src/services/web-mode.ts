import { Channel } from '@tauri-apps/api/core'

import {
  cloudflaredLogin as cloudflaredLoginCommand,
  cloudflaredSetupTunnel as cloudflaredSetupTunnelCommand,
  ensureCloudflared as ensureCloudflaredCommand,
  getWebModeStatus as getWebModeStatusCommand,
  installWebDashboard as installWebDashboardCommand,
  resetCloudflaredTunnel as resetCloudflaredTunnelCommand,
  saveWebMode as saveWebModeCommand,
} from './cmds'

export type { WebModeStatus } from './bindings'

export const getWebModeStatus = () => getWebModeStatusCommand()

export const saveWebMode = (
  enabled: boolean,
  port: number,
  remoteEnabled: boolean,
  domain: string | null,
) => saveWebModeCommand(enabled, port, remoteEnabled, domain)

function withChannel<T>(run: (channel: Channel<T>) => Promise<unknown>) {
  return (onEvent: (event: T) => void) => {
    const channel = new Channel<T>()
    channel.onmessage = onEvent
    return run(channel)
  }
}

/** Resolves to the binary path; downloads only when the system has no cloudflared. */
export const ensureCloudflared = withChannel(ensureCloudflaredCommand)

export const cloudflaredLogin = () => cloudflaredLoginCommand()

export const cloudflaredSetupTunnel = (domain: string) => cloudflaredSetupTunnelCommand(domain)

export const resetCloudflaredTunnel = () => resetCloudflaredTunnelCommand()

export const installWebDashboard = withChannel(installWebDashboardCommand)

/** metacubexd pre-fills its setup form from these query parameters. */
export function dashboardUrl(host: string, port: number, secret: string) {
  return `http://${host}:${port}/ui/#/setup?hostname=${host}&port=${port}&secret=${encodeURIComponent(secret)}`
}

export function remoteDashboardUrl(domain: string, secret: string) {
  return `https://${domain}/ui/#/setup?hostname=${domain}&port=443&secret=${encodeURIComponent(secret)}`
}
