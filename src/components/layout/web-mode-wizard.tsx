import {
  Box,
  Button,
  CircularProgress,
  LinearProgress,
  TextField,
  Typography,
} from '@mui/material'
import { useLockFn } from 'ahooks'
import { useState } from 'react'
import { useTranslation } from 'react-i18next'

import { BaseDialog } from '@/components/base'
import { useVerge } from '@/hooks/use-verge'
import { mutate } from '@/services/mutate'
import { showNotice } from '@/services/notice-service'
import { ensureCloudflared, saveWebMode } from '@/services/web-mode'

type Step = 'ask' | 'domain' | 'download'

/**
 * First-launch wizard: web mode is opt-in, and remote exposure needs a Cloudflare domain.
 * The cloudflared binary is fetched once here when the user goes remote.
 */
export function WebModeWizard() {
  const { t } = useTranslation()
  const { verge, patchVerge } = useVerge()
  const [step, setStep] = useState<Step | null>(null)
  // Once the user answers (or closes) the first-run question it stays closed for this session.
  const [dismissed, setDismissed] = useState(false)
  const [enabled, setEnabled] = useState(false)
  const [domain, setDomain] = useState('')
  const [busy, setBusy] = useState(false)
  const [download, setDownload] = useState({ loaded: 0, total: 0 })

  const pending = verge !== undefined && verge.web_mode_wizard_done !== true
  const current: Step | null = dismissed ? null : (step ?? (pending ? 'ask' : null))
  const close = () => {
    if (!busy) setDismissed(true)
  }

  const persist = async (withRemote: boolean, cfDomain: string | null) => {
    await mutate(() => saveWebMode(enabled, verge?.web_mode_port ?? 9097, withRemote, cfDomain), {
      id: 'web-mode-wizard-save',
      errorNotice: false,
    })
    await patchVerge({ web_mode_wizard_done: true })
  }

  const finish = useLockFn(async (withRemote: boolean, cfDomain: string | null) => {
    setBusy(true)
    try {
      await persist(withRemote, cfDomain)
      if (enabled && withRemote) {
        setStep('download')
        setDownload({ loaded: 0, total: 0 })
        try {
          await ensureCloudflared((event) => {
            if (event.event === 'Started') {
              const total = 'contentLength' in event.data ? event.data.contentLength : 0
              setDownload({ loaded: 0, total: typeof total === 'number' ? total : 0 })
            } else if (event.event === 'Progress') {
              const chunk = 'chunkLength' in event.data ? event.data.chunkLength : 0
              setDownload((prev) => ({ ...prev, loaded: prev.loaded + chunk }))
            }
          })
        } catch (err) {
          // Remote access stays configured; the settings dialog offers a retry.
          showNotice.warning('settings.modals.webModeWizard.messages.downloadFailed', err)
        }
      }
      setDismissed(true)
    } catch (err) {
      showNotice.error('shared.feedback.notifications.common.saveFailed', err, 4000)
    } finally {
      setBusy(false)
    }
  })

  const progress =
    download.total > 0 ? Math.min((download.loaded / download.total) * 100, 100) : null

  return (
    <BaseDialog
      open={current !== null}
      title={t('settings.modals.webModeWizard.title')}
      contentSx={{ width: 440 }}
      disableCancel
      disableOk
      onClose={close}
    >
      {current === 'ask' && (
        <>
          <Typography variant="body1" sx={{ mb: 1 }}>
            {t('settings.modals.webModeWizard.ask.title')}
          </Typography>
          <Typography variant="body2" color="text.secondary">
            {t('settings.modals.webModeWizard.ask.description')}
          </Typography>
          <Box sx={{ display: 'flex', justifyContent: 'flex-end', gap: 1, mt: 3 }}>
            <Button disabled={busy} onClick={() => void finish(false, null)}>
              {t('settings.modals.webModeWizard.ask.skip')}
            </Button>
            <Button
              variant="contained"
              disabled={busy}
              onClick={() => {
                setEnabled(true)
                setStep('domain')
              }}
            >
              {t('settings.modals.webModeWizard.ask.enable')}
            </Button>
          </Box>
        </>
      )}

      {current === 'domain' && (
        <>
          <Typography variant="body1" sx={{ mb: 1 }}>
            {t('settings.modals.webModeWizard.domain.title')}
          </Typography>
          <Typography variant="body2" color="text.secondary" sx={{ mb: 2 }}>
            {t('settings.modals.webModeWizard.domain.description')}
          </Typography>
          <TextField
            fullWidth
            size="small"
            label={t('settings.sections.webMode.fields.domain')}
            placeholder={t('settings.sections.webMode.placeholders.domain')}
            value={domain}
            onChange={(e) => setDomain(e.target.value)}
          />
          <Box sx={{ display: 'flex', justifyContent: 'flex-end', gap: 1, mt: 3 }}>
            <Button disabled={busy} onClick={() => void finish(false, null)}>
              {t('settings.modals.webModeWizard.domain.lanOnly')}
            </Button>
            <Button
              variant="contained"
              disabled={busy || !domain.trim()}
              onClick={() => void finish(true, domain.trim())}
            >
              {t('settings.modals.webModeWizard.domain.enableRemote')}
            </Button>
          </Box>
        </>
      )}

      {current === 'download' && (
        <Box sx={{ display: 'flex', alignItems: 'center', gap: 2 }}>
          <CircularProgress size={20} />
          <Box sx={{ flex: 1 }}>
            <Typography variant="body2">
              {t('settings.modals.webModeWizard.download.title')}
            </Typography>
            <LinearProgress
              sx={{ mt: 1 }}
              variant={progress === null ? 'indeterminate' : 'determinate'}
              value={progress ?? undefined}
            />
          </Box>
        </Box>
      )}
    </BaseDialog>
  )
}
