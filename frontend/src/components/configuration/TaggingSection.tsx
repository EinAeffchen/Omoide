import { useState } from "react";
import { FormGroup, Grid, TextField, MenuItem } from "@mui/material";
import { ConfigSectionProps, SwitchSetting } from "./shared";
import RamModelDownloadStatus from "./RamModelDownloadStatus";

export default function TaggingSection({
  config,
  onValueChange,
}: ConfigSectionProps) {
  // Local text buffer — avoids cursor-jump from the split→join round-trip.
  const [customTagsText, setCustomTagsText] = useState<string | null>(null);

  return (
    <Grid container spacing={2}>
      <Grid size={{ xs: 12 }}>
        <TextField
          label="Custom Tags"
          value={customTagsText ?? config.tagging.custom_tags.join(",")}
          onChange={(e) => setCustomTagsText(e.target.value)}
          onBlur={(e) => {
            onValueChange("tagging", "custom_tags", e.target.value.split(","));
            setCustomTagsText(null);
          }}
          fullWidth
          margin="normal"
          helperText="Comma-separated list of tags"
        />
      </Grid>
      <Grid size={{ xs: 12 }}>
        <FormGroup>
          <SwitchSetting
            label="Auto Tagging"
            checked={config.tagging.auto_tagging}
            onChange={(checked) =>
              onValueChange("tagging", "auto_tagging", checked)
            }
            description="Detects descriptive tags in photos and video scenes."
          />
          <SwitchSetting
            label="Use Default Tags"
            checked={config.tagging.use_default_tags}
            onChange={(checked) =>
              onValueChange("tagging", "use_default_tags", checked)
            }
            description="Includes a curated set of common tags alongside your custom list."
          />
          <SwitchSetting
            label="Learn from tag corrections"
            checked={config.tagging.learn_from_feedback}
            onChange={(checked) => onValueChange("tagging", "learn_from_feedback", checked)}
            description="Tunes future runs using explicitly added and removed tags when enough examples exist. Removed tags stay excluded even with learning off."
          />
        </FormGroup>
      </Grid>
      <Grid size={{ xs: 12, md: 6 }}>
        <TextField select fullWidth margin="normal" label="Photo coverage"
          value={config.tagging.photo_views}
          onChange={(event) => onValueChange("tagging", "photo_views", event.target.value as "center" | "full" | "multi")}
          helperText="Full image preserves the edges. Multiple views also inspect crops and take longer.">
          <MenuItem value="center">Center crop</MenuItem>
          <MenuItem value="full">Full image</MenuItem>
          <MenuItem value="multi">Full image and crops</MenuItem>
        </TextField>
      </Grid>
      <Grid size={{ xs: 12, md: 6 }}>
        <TextField select fullWidth margin="normal" label="Tag detector"
          value={config.tagging.backend}
          onChange={(event) => onValueChange("tagging", "backend", event.target.value as "clip" | "hybrid")}
          helperText="RAM++ tags photos; other tags and video scenes use CLIP.">
          <MenuItem value="clip">CLIP</MenuItem>
          <MenuItem value="hybrid">RAM++ and CLIP</MenuItem>
        </TextField>
      </Grid>
      {config.tagging.backend === "hybrid" && <Grid size={{ xs: 12 }}>
        <TextField fullWidth margin="normal" label="RAM++ model file"
          value={config.tagging.ram_model_path ?? ""}
          onChange={(event) => onValueChange("tagging", "ram_model_path", event.target.value || null)}
          placeholder="Automatic download"
          helperText="Optional local model override. Leave blank to download RAM++ automatically after saving (about 908 MB)." />
        <RamModelDownloadStatus enabled={config.tagging.auto_tagging} automatic={!config.tagging.ram_model_path?.trim()} />
      </Grid>}
      <Grid size={{ xs: 12, md: 6 }}>
        <TextField fullWidth margin="normal" type="number" label="CLIP similarity cutoff"
          value={config.tagging.similarity_threshold}
          onChange={(event) => { const value = Number(event.target.value); if (Number.isFinite(value) && value >= 0 && value <= 1) onValueChange("tagging", "similarity_threshold", value); }}
          slotProps={{ htmlInput: { min: 0, max: 1, step: 0.01 } }}
          helperText="Used for tags without a measured cutoff. Lower finds more matches and can add incorrect tags." />
      </Grid>
    </Grid>
  );
}
