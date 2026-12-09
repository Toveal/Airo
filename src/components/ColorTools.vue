<template>
  <div class="tools">
    <section class="palette-panel" :aria-label="t('tools.palettes')">
      <h3>{{ t('tools.palettes') }}</h3>
      <div class="palettes">
        <button v-for="palette in PALETTES" :key="palette.id" class="palette"
          :aria-label="t(`tools.${palette.id}`)" :title="t(`tools.${palette.id}`)"
          @click="suggest({ highlight: fromHex(palette.outline), hotlight: fromHex(palette.fill) })">
          <span :style="{ borderColor: palette.outline, background: palette.fill }" />
          {{ t(`tools.${palette.id}`) }}
        </button>
      </div>
      <div class="tool-actions">
        <button class="tool-button" @click="suggest({ highlight: { ...outline }, hotlight: matchingPair(outline).hotlight })">{{ t('tools.match') }}</button>
        <button class="tool-button" :disabled="loading" @click="fromWallpaper">
          {{ loading ? t('tools.analyzing') : t('tools.wallpaper') }}
        </button>
      </div>
      <p class="hint">{{ t('tools.localHint') }}</p>
      <p v-if="error" class="error" role="alert">{{ error }}</p>
    </section>

    <ColorPreview :outline="candidate?.highlight ?? outline" :fill="candidate?.hotlight ?? fill" />

    <div v-if="candidate" class="suggestion" role="status">
      <p>{{ t('tools.suggestion') }}</p>
      <div class="tool-actions">
        <button class="tool-button accept" @click="accept">{{ t('tools.use') }}</button>
        <button class="tool-button" @click="candidate = null">{{ t('tools.cancel') }}</button>
      </div>
    </div>
  </div>
</template>

<script setup>
import { ref, watch } from 'vue';
import { useI18n } from 'vue-i18n';
import { invoke } from '@tauri-apps/api/core';
import { fromHex, matchingPair, PALETTES } from '../lib/color.js';
import ColorPreview from './ColorPreview.vue';

const props = defineProps({
  monitorId: { type: String, required: true },
  outline: { type: Object, required: true },
  fill: { type: Object, required: true },
});
const emit = defineEmits(['choose']);
const { t } = useI18n();
const candidate = ref(null);
const loading = ref(false);
const error = ref('');
let request = 0;

// A direct edit wins over an earlier suggestion or an in-flight wallpaper request.
watch(() => [props.monitorId, props.outline, props.fill], () => {
  request++;
  candidate.value = null;
  loading.value = false;
  error.value = '';
}, { deep: true });

function suggest(colors) {
  request++;
  loading.value = false;
  error.value = '';
  candidate.value = colors;
}

async function fromWallpaper() {
  const current = ++request;
  loading.value = true;
  error.value = '';
  try {
    const base = await invoke('wallpaper_color', { monitorId: props.monitorId });
    if (current === request) candidate.value = matchingPair(base);
  } catch (cause) {
    console.error('[airo] wallpaper analysis failed:', cause);
    if (current === request) error.value = t('tools.wallpaperError');
  } finally {
    if (current === request) loading.value = false;
  }
}

function accept() {
  if (!candidate.value) return;
  emit('choose', candidate.value);
  candidate.value = null;
}
</script>

<style scoped>
.tools { display: flex; flex-direction: column; gap: 16px; }
.palette-panel { padding: 14px; border: 1px solid var(--border-primary); border-radius: var(--radius-lg); background: var(--bg-card); }
h3 { font-size: 13px; font-weight: 600; margin-bottom: 12px; }
.palettes { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 10px; }
.palette { display: flex; align-items: center; gap: 6px; border: 0; padding: 4px 0; background: transparent; color: var(--text-secondary); font: inherit; font-size: 11px; cursor: pointer; }
.palette span { width: 22px; height: 22px; border: 3px solid; border-radius: 6px; flex-shrink: 0; }
.tool-actions { display: flex; flex-wrap: wrap; gap: 8px; margin-top: 12px; }
.tool-button { padding: 7px 10px; border: 1px solid var(--border-primary); border-radius: var(--radius-sm); background: var(--bg-secondary); color: var(--text-primary); font: inherit; font-size: 12px; cursor: pointer; }
.tool-button:disabled { opacity: 0.5; cursor: wait; }
.tool-button.accept { color: white; background: var(--accent); }
.hint, .suggestion p { color: var(--text-tertiary); font-size: 11px; line-height: 1.5; margin-top: 10px; }
.suggestion { padding: 12px; border: 1px solid var(--border-focus); border-radius: var(--radius-md); }
.suggestion p { margin-top: 0; color: var(--text-secondary); }
.error { margin-top: 8px; color: #e05252; font-size: 12px; }
</style>
