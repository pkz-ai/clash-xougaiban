import { ContentCopy, OpenInNew } from '@mui/icons-material'
import {
  Alert,
  Box,
  Button,
  CircularProgress,
  LinearProgress,
  ListItem,
  ListItemText,
  Stack,
  TextField,
  Typography,
} from '@mui/material'
import { useLockFn } from 'ahooks'
import { useEffect, useRef, useState, type Ref } from 'react'
import { useTranslation } from 'react-i18next'

import { BaseDialog, DialogRef, Switch } from '@/components/base'
import type { DownloadEvent } from '@/services/bindings'
import { mutate } from '@/services/mutate'
import { showNotice } from '@/services/notice-service'
import { useQuery } from '@/services/query-client'
import {
  cloudflaredLogin,
  dashboardUrl,
  ensureCloudflared,
  getWebModeStatus,
  installWebDashboard,
  remoteDashboardUrl,
  saveWebMode,
  type WebModeStatus,
} from '@/services/web-mode'
import { openExternalUrl } from '@/utils/open-external-url'

import { useSettingDialog } from '../settings-search-context'

interface Props {
  ref?: Ref<DialogRef>
}

type DownloadKind = 'cloudflared' | 'dashboard'

export function WebModeViewer({ ref }: Props) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const [enabled, setEnabled] = useState(false)
  const [port, setPort] = useState('9097')
  const [remoteEnabled, setRemoteEnabled] = useState(false)
  const [domain, setDomain] = useState('')
  const [saving, setSaving] = useState(false)
  const [download, setDownload] = useState<{
    kind: DownloadKind
    loaded: number
    total: number
  } | null>(null)
  const [loginBusy, setLoginBusy] = useState(false)
  const copyTimerRef = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)
  const [copied, setCopied] = useState<string | null>(null)

  const { data: status, refetch } = useQuery({
    queryKey: ['getWebModeStatus'],
    queryFn: getWebModeStatus,
    enabled: open,
  })

  useSettingDialog(ref, 'web-mode-viewer', open, () => ({
    open: () => {
      setOpen(true)
      void refetch().then((result) => syncForm(result.data))
    },
    close: () => setOpen(false),
  }))

  // The tunnel connects and the login certificate lands asynchronously; keep the panel current.
  useEffect(() => {
    if (!open) return
    const timer = setInterval(() => void refetch(), 3000)
    return () => clearInterval(timer)
  }, [open, refetch])

  const syncForm = (next?: WebModeStatus) => {
    if (!next) return
    setEnabled(next.enabled)
    setPort(String(next.port))
    setRemoteEnabled(next.remoteEnabled)
    setDomain(next.domain)
  }

  const closeDialog = () => {
    clearTimeout(copyTimerRef.current)
    setCopied(null)
    setOpen(false)
  }

  const onSave = useLockFn(async () => {
    const parsedPort = Number(port)
    if (!Number.isInteger(parsedPort) || parsedPort < 1 || parsedPort > 65535) {
      showNotice.error('settings.sections.webMode.messages.invalidPort')
      return
    }
    try {
      setSaving(true)
      await mutate(() => saveWebMode(enabled, parsedPort, remoteEnabled, domain.trim() || null), {
        id: 'save-web-mode',
        errorNotice: false,
      })
      await refetch()
      showNotice.success('shared.feedback.notifications.common.saveSuccess')
    } catch (err) {
      showNotice.error('shared.feedback.notifications.common.saveFailed', err, 4000)
    } finally {
      setSaving(false)
    }
  })

  const runDownload = useLockFn(
    async (kind: DownloadKind, start: (onEvent: (event: DownloadEvent) => void) => Promise<unknown>) => {
      setDownload({ kind, loaded: 0, total: 0 })
      try {
        await start((event) => {
          if (event.event === 'Started') {
            const total = 'contentLength' in event.data ? event.data.contentLength : undefined
            setDownload({ kind, loaded: 0, total: typeof total === 'number' ? total : 0 })
          } else if (event.event === 'Progress') {
            const chunk = 'chunkLength' in event.data ? event.data.chunkLength : 0
            setDownload((prev) =>
              prev ? { ...prev, loaded: prev.loaded + (typeof chunk === 'number' ? chunk : 0) } : prev,
            )
          }
        })
        showNotice.success('shared.feedback.notifications.common.saveSuccess')
        await refetch()
      } catch (err) {
        showNotice.error('shared.feedback.notifications.common.saveFailed', err, 4000)
      } finally {
        setDownload(null)
      }
    },
  )

  const onEnsureCloudflared = () => runDownload('cloudflared', ensureCloudflared)

  const onInstallDashboard = () => runDownload('dashboard', installWebDashboard)

  const onLogin = useLockFn(async () => {
    try {
      setLoginBusy(true)
      const url = await cloudflaredLogin()
      await openExternalUrl(url)
    } catch (err) {
      showNotice.error('settings.sections.webMode.messages.loginFailed', err, 4000)
    } finally {
      setLoginBusy(false)
    }
  })

  const copy = useLockFn(async (key: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text)
      setCopied(key)
      clearTimeout(copyTimerRef.current)
      copyTimerRef.current = setTimeout(() => setCopied(null), 1500)
    } catch {
      showNotice.error('settings.sections.webMode.messages.copyFailed')
    }
  })

  const openUrl = useLockFn(async (url: string) => {
    try {
      await openExternalUrl(url)
    } catch (err) {
      showNotice.error('settings.sections.webMode.messages.openFailed', err)
    }
  })

  const cf = status?.cloudflared
  const localUrl = status ? dashboardUrl('127.0.0.1', status.port, status.secret) : ''
  const remoteUrl =
    status && status.domain ? remoteDashboardUrl(status.domain, status.secret) : cf?.publicUrl ?? ''
  const downloadProgress =
    download && download.total > 0
      ? Math.min((download.loaded / download.total) * 100, 100)
      : null

  return (
    <BaseDialog
      open={open}
      title={t('settings.sections.webMode.title')}
      contentSx={{ width: 460, maxHeight: '70vh', overflowY: 'auto' }}
      okBtn={
        saving ? (
          <Box sx={{ display: 'flex', alignItems: 'center', gap: 1 }}>
            <CircularProgress size={16} color="inherit" />
            {t('shared.statuses.saving')}
          </Box>
        ) : (
          t('shared.actions.save')
        )
      }
      cancelBtn={t('shared.actions.cancel')}
      onClose={closeDialog}
      onCancel={closeDialog}
      onOk={onSave}
    >
      <span data-settings-dialog="web-mode-viewer" />
      <ListItem
        data-setting-target="settings.sections.webMode.fields.enable"
        sx={{ padding: '5px 2px' }}
        secondaryAction={
          <Switch edge="end" checked={enabled} onChange={(e) => setEnabled(e.target.checked)} disabled={saving} />
        }
      >
        <ListItemText
          primary={t('settings.sections.webMode.fields.enable')}
          secondary={t('settings.sections.webMode.hints.enable')}
        />
      </ListItem>

      <ListItem sx={{ padding: '5px 2px', gap: 1 }}>
        <ListItemText primary={t('settings.sections.webMode.fields.port')} />
        <TextField
          size="small"
          type="number"
          sx={{ width: 120 }}
          value={port}
          onChange={(e) => setPort(e.target.value)}
          disabled={saving}
        />
      </ListItem>

      <ListItem
        data-setting-target="settings.sections.webMode.fields.remote"
        sx={{ padding: '5px 2px' }}
        secondaryAction={
          <Switch
            edge="end"
            checked={remoteEnabled}
            onChange={(e) => setRemoteEnabled(e.target.checked)}
            disabled={saving || !enabled}
          />
        }
      >
        <ListItemText
          primary={t('settings.sections.webMode.fields.remote')}
          secondary={t('settings.sections.webMode.hints.remote')}
        />
      </ListItem>

      <ListItem sx={{ padding: '5px 2px', gap: 1 }}>
        <ListItemText primary={t('settings.sections.webMode.fields.domain')} />
        <TextField
          size="small"
          sx={{ width: 240 }}
          placeholder={t('settings.sections.webMode.placeholders.domain')}
          value={domain}
          onChange={(e) => setDomain(e.target.value)}
          disabled={saving || !remoteEnabled}
        />
      </ListItem>

      {enabled && status && (
        <Stack spacing={1} sx={{ mt: 1, px: '2px' }}>
          <Alert severity="info">
            {t('settings.sections.webMode.hints.secret')}{' '}
            <Box component="span" sx={{ fontFamily: 'monospace', userSelect: 'text' }}>
              {status.secret || '—'}
            </Box>{' '}
            <Button
              size="small"
              startIcon={<ContentCopy />}
              onClick={() => void copy('secret', status.secret)}
            >
              {copied === 'secret' ? t('shared.feedback.notifications.common.copySuccess') : t('settings.sections.webMode.actions.copy')}
            </Button>
          </Alert>

          <Box sx={{ display: 'flex', alignItems: 'center', gap: 1, flexWrap: 'wrap' }}>
            <Typography variant="body2">{t('settings.sections.webMode.fields.localUrl')}</Typography>
            <Button size="small" endIcon={<OpenInNew />} onClick={() => void openUrl(localUrl)}>
              127.0.0.1:{status.port}
            </Button>
            {(status.lanAddresses ?? []).map((address) => (
              <Button
                key={address}
                size="small"
                endIcon={<OpenInNew />}
                onClick={() => void openUrl(dashboardUrl(address, status.port, status.secret))}
              >
                {address}
              </Button>
            ))}
          </Box>

          {!status.dashboardInstalled && (
            <Alert
              severity="warning"
              action={
                <Button
                  color="inherit"
                  size="small"
                  disabled={download !== null}
                  onClick={onInstallDashboard}
                >
                  {download?.kind === 'dashboard'
                    ? t('shared.statuses.loading')
                    : t('settings.sections.webMode.actions.installDashboard')}
                </Button>
              }
            >
              {t('settings.sections.webMode.hints.dashboardMissing')}
            </Alert>
          )}

          {remoteEnabled && (
            <Box sx={{ display: 'flex', flexDirection: 'column', gap: 1 }}>
              <Typography variant="subtitle2">{t('settings.sections.webMode.cloudflare.title')}</Typography>
              {cf && !cf.installed && (
                <Alert
                  severity="warning"
                  action={
                    <Button color="inherit" size="small" disabled={download !== null} onClick={onEnsureCloudflared}>
                      {download?.kind === 'cloudflared'
                        ? t('shared.statuses.loading')
                        : t('settings.sections.webMode.actions.downloadCloudflared')}
                    </Button>
                  }
                >
                  {t('settings.sections.webMode.cloudflare.notInstalled')}
                </Alert>
              )}
              {download && (
                <Box>
                  <LinearProgress variant={downloadProgress === null ? 'indeterminate' : 'determinate'} value={downloadProgress ?? undefined} />
                  <Typography variant="caption">
                    {t('settings.sections.webMode.statuses.downloading', {
                      name:
                        download.kind === 'cloudflared'
                          ? t('settings.sections.webMode.names.cloudflared')
                          : t('settings.sections.webMode.names.dashboard'),
                    })}
                  </Typography>
                </Box>
              )}
              {cf?.installed && status.domain && !cf.certReady && (
                <Alert
                  severity="info"
                  action={
                    <Button color="inherit" size="small" disabled={loginBusy} onClick={onLogin}>
                      {loginBusy ? t('shared.statuses.loading') : t('settings.sections.webMode.actions.login')}
                    </Button>
                  }
                >
                  {t('settings.sections.webMode.cloudflare.loginRequired')}
                </Alert>
              )}
              {cf?.running && (
                <Typography variant="body2">
                  {cf.connected ? t('settings.sections.webMode.statuses.connected') : t('settings.sections.webMode.statuses.connecting')}
                  {remoteUrl && (
                    <>
                      {' · '}
                      <Box
                        component="span"
                        sx={{ textDecoration: 'underline', cursor: 'pointer', userSelect: 'text' }}
                        onClick={() => void openUrl(remoteUrl)}
                      >
                        {remoteUrl}
                      </Box>
                    </>
                  )}
                </Typography>
              )}
              {cf?.lastError && (
                <Alert severity="error" sx={{ userSelect: 'text' }}>
                  {cf.lastError}
                </Alert>
              )}
            </Box>
          )}
        </Stack>
      )}
    </BaseDialog>
  )
}
