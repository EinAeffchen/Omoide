import { useEffect, useState } from "react";
import { Alert, Box, LinearProgress, Typography } from "@mui/material";
import { getRamModelStatus, RamModelStatus } from "../../services/config";

export default function RamModelDownloadStatus({
  enabled,
  automatic,
}: {
  enabled: boolean;
  automatic: boolean;
}) {
  const [status, setStatus] = useState<RamModelStatus | null>(null);

  useEffect(() => {
    if (!enabled || !automatic) return;
    const controller = new AbortController();
    let timer: ReturnType<typeof setTimeout> | undefined;
    setStatus(null);
    const poll = async () => {
      let delay = 5000;
      try {
        const latest = await getRamModelStatus(controller.signal);
        if (controller.signal.aborted) return;
        setStatus(latest);
        if (latest.status === "downloading") delay = 1000;
      } catch (error) {
        if (controller.signal.aborted) return;
        setStatus({
          status: "error",
          mode: "automatic",
          error: error instanceof Error ? error.message : "Could not check model download",
        });
      }
      if (!controller.signal.aborted) timer = setTimeout(poll, delay);
    };
    void poll();
    return () => {
      controller.abort();
      if (timer !== undefined) clearTimeout(timer);
    };
  }, [enabled, automatic]);

  if (!enabled || !automatic) return null;
  if (status?.status === "ready") {
    return <Alert severity="success">RAM++ model is ready.</Alert>;
  }
  if (status?.status === "error") {
    return (
      <Alert severity="error">
        RAM++ setup failed: {status.error} CLIP remains available. Save settings again to retry.
      </Alert>
    );
  }
  if (status?.status === "downloading") {
    const total = status.total_bytes ?? 0;
    const progress = total > 0
      ? Math.min(100, Math.max(0, ((status.downloaded_bytes ?? 0) / total) * 100))
      : 0;
    return (
      <Alert severity="info">
        <Typography variant="body2">
          Downloading RAM++ model files{total > 0 ? ` (${Math.round(progress)}% of ${Math.round(total / 1_000_000)} MB)` : ""}.
          You can continue using Omoide.
        </Typography>
        <Box sx={{ mt: 1 }}>
          <LinearProgress aria-label="RAM++ model download" variant={total > 0 ? "determinate" : "indeterminate"} value={progress} />
        </Box>
      </Alert>
    );
  }
  return <Alert severity="info">Save settings to prepare RAM++ automatically.</Alert>;
}
