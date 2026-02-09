<template>
  <div class="container">
    <h1>🎤 Voice Bridge</h1>
    <p class="tagline">Офлайн перевод голоса RU↔EN в реальном времени</p>

    <div class="controls">
      <select v-model="sourceLang" class="lang-select" :disabled="isListening">
        <option value="en">🇺🇸 English</option>
        <option value="ru">🇷🇺 Русский</option>
      </select>
      <span class="arrow">→</span>
      <select v-model="targetLang" class="lang-select" :disabled="isListening">
        <option value="ru">🇷🇺 Русский</option>
        <option value="en">🇺🇸 English</option>
      </select>
      <button
        :class="['start-btn', { active: isListening }]"
        @click="toggleListening"
      >
        {{ isListening ? '🛑 Стоп' : '▶️ Старт' }}
      </button>
      <button
        class="demo-btn"
        :disabled="isListening"
        @click="runDemo"
      >
        🔊 Демо TTS
      </button>
    </div>

    <div class="call-mode-section">
      <label class="checkbox-label">
        <input type="checkbox" v-model="callMode" :disabled="isListening" />
        <span>Режим созвона</span>
      </label>
      <p v-if="callMode" class="call-hint">
        Ваш голос → перевод в звонок; голос собеседника → перевод вам в колонки.
      </p>
      <template v-if="callMode">
        <div class="device-row">
          <label>Микрофон (ваш голос):</label>
          <select v-model="micDeviceName" class="device-select" :disabled="isListening">
            <option value="">По умолчанию</option>
            <option v-for="d in inputDevices" :key="d.id" :value="d.name">{{ d.name }}</option>
          </select>
        </div>
        <div class="device-row">
          <label>Аудио звонка (голос собеседника):</label>
          <select v-model="inboundDeviceName" class="device-select" :disabled="isListening">
            <option value="">— не использовать —</option>
            <option v-for="d in inputDevices" :key="'in-' + d.id" :value="d.name">{{ d.name }}</option>
          </select>
        </div>
        <div class="call-instructions">
          <strong>Как настроить созвон:</strong>
          <ul>
            <li>Установите виртуальный кабель (например <a href="https://vb-audio.com/Cable/" target="_blank" rel="noopener">VB-Cable</a>).</li>
            <li>В Windows: установите <strong>устройство воспроизведения по умолчанию</strong> на вход кабеля (CABLE Input), чтобы перевод вашей речи шёл в звонок.</li>
            <li>В программе звонка (Zoom, Teams) выберите <strong>виртуальный микрофон</strong> (CABLE Output) как микрофон — собеседник услышит только перевод.</li>
            <li>Чтобы слышать перевод речи собеседника: направьте вывод звонка во второй кабель и выберите его выше в «Аудио звонка».</li>
          </ul>
        </div>
      </template>
    </div>

    <div class="status" :class="{ listening: isListening }">
      {{ statusText }}
    </div>

    <div class="log-section">
      <h3>Лог переводов (последние 10)</h3>
      <div class="log">
        <div
          v-for="(entry, index) in logEntries"
          :key="index"
          class="log-item"
          :class="entry.direction"
        >
          <span class="log-time">{{ entry.time }}</span>
          <span class="log-dir" :title="entry.direction === 'inbound' ? 'Голос собеседника' : 'Ваш голос'">
            {{ entry.direction === 'inbound' ? '←' : '→' }}
          </span>
          <span class="log-original">{{ entry.original }}</span>
          <span class="log-arrow">→</span>
          <span class="log-translated">{{ entry.translated }}</span>
        </div>
        <div v-if="logEntries.length === 0" class="log-empty">
          Пока нет переводов. Нажмите Старт и говорите в микрофон.
        </div>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import { ref, onMounted, onUnmounted } from 'vue'
import { core, event } from '@tauri-apps/api'

interface TranslationEntry {
  original: string
  translated: string
  time: string
  direction?: string
}

interface AudioDeviceInfo {
  id: string
  name: string
}

const sourceLang = ref<'en' | 'ru'>('en')
const targetLang = ref<'ru' | 'en'>('ru')
const isListening = ref(false)
const logEntries = ref<TranslationEntry[]>([])
const statusText = ref('Готов к переводу')
const callMode = ref(false)
const micDeviceName = ref('')
const inboundDeviceName = ref('')
const inputDevices = ref<AudioDeviceInfo[]>([])
let unlisten: (() => void) | null = null

async function loadInputDevices() {
  try {
    inputDevices.value = await core.invoke<AudioDeviceInfo[]>('get_audio_input_devices')
  } catch (e) {
    console.error('get_audio_input_devices', e)
  }
}

function addLogEntry(entry: TranslationEntry) {
  const e = { ...entry, direction: entry.direction ?? 'outbound' }
  logEntries.value.unshift(e)
  if (logEntries.value.length > 10) {
    logEntries.value.pop()
  }
}

async function runDemo() {
  try {
    await core.invoke('demo_phrase', { args: { targetLang: targetLang.value } })
  } catch (e) {
    console.error(e)
    addLogEntry({
      original: 'Демо TTS',
      translated: `Ошибка: ${e}`,
      time: new Date().toLocaleTimeString('ru-RU', { hour: '2-digit', minute: '2-digit', second: '2-digit' })
    })
  }
}

async function toggleListening() {
  try {
    if (isListening.value) {
      const result = await core.invoke<string>('stop_recording')
      statusText.value = 'Остановлено'
      isListening.value = false
      addLogEntry({
        original: '(запись остановлена)',
        translated: result,
        time: new Date().toLocaleTimeString('ru-RU', { hour: '2-digit', minute: '2-digit', second: '2-digit' })
      })
    } else {
      isListening.value = true
      statusText.value = '🎤 Слушаю микрофон...'
      await core.invoke<string>('start_recording', {
        args: {
          sourceLang: sourceLang.value,
          targetLang: targetLang.value,
          callMode: callMode.value,
          micDeviceName: micDeviceName.value || null,
          inboundDeviceName: inboundDeviceName.value || null
        }
      })
      statusText.value = callMode.value
        ? `🎤 Режим созвона: ${sourceLang.value} → ${targetLang.value}`
        : `🎤 Запись: ${sourceLang.value} → ${targetLang.value}`
    }
  } catch (e) {
    statusText.value = 'Ошибка'
    isListening.value = false
    addLogEntry({
      original: 'Ошибка',
      translated: String(e),
      time: new Date().toLocaleTimeString('ru-RU', { hour: '2-digit', minute: '2-digit', second: '2-digit' })
    })
  }
}

onMounted(async () => {
  await loadInputDevices()
  try {
    unlisten = await event.listen<TranslationEntry>('translation', (ev: { payload: TranslationEntry }) => {
      addLogEntry({ ...ev.payload, direction: ev.payload.direction ?? 'outbound' })
    })
  } catch (_) {
    // не в Tauri (dev в браузере)
  }
  addLogEntry({
    original: '—',
    translated: 'Voice Bridge готов. Выберите языки и нажмите Старт. Режим созвона — для звонков.',
    time: new Date().toLocaleTimeString('ru-RU', { hour: '2-digit', minute: '2-digit', second: '2-digit' }),
    direction: 'outbound'
  })
})

onUnmounted(() => {
  unlisten?.()
})
</script>

<style scoped>
.container {
  max-width: 560px;
  margin: 0 auto;
  padding: 1.5rem;
  font-family: -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, sans-serif;
}

h1 {
  margin: 0 0 0.25rem 0;
  font-size: 1.5rem;
}

.tagline {
  margin: 0 0 1.5rem 0;
  color: #64748b;
  font-size: 0.9rem;
}

.controls {
  display: flex;
  gap: 0.75rem;
  align-items: center;
  margin-bottom: 1rem;
  justify-content: center;
  flex-wrap: wrap;
}

.lang-select {
  padding: 0.5rem 0.75rem;
  border: 2px solid #e2e8f0;
  border-radius: 8px;
  font-size: 0.95rem;
  background: white;
}

.lang-select:disabled {
  opacity: 0.8;
  cursor: not-allowed;
}

.arrow {
  color: #64748b;
  font-weight: bold;
}

.start-btn {
  padding: 0.5rem 1.25rem;
  border: none;
  border-radius: 8px;
  font-size: 1rem;
  font-weight: bold;
  cursor: pointer;
  transition: all 0.2s;
}

.start-btn:not(.active) {
  background: #3b82f6;
  color: white;
}

.start-btn.active {
  background: #ef4444;
  color: white;
  animation: pulse 1.5s infinite;
}

.demo-btn {
  padding: 0.5rem 1rem;
  border: 2px solid #94a3b8;
  border-radius: 8px;
  font-size: 0.9rem;
  background: #f1f5f9;
  color: #475569;
  cursor: pointer;
}
.demo-btn:disabled {
  opacity: 0.6;
  cursor: not-allowed;
}
.demo-btn:hover:not(:disabled) {
  background: #e2e8f0;
}

@keyframes pulse {
  0%, 100% { transform: scale(1); }
  50% { transform: scale(1.03); }
}

.status {
  text-align: center;
  padding: 0.75rem;
  border-radius: 8px;
  font-weight: 600;
  margin-bottom: 1rem;
  font-size: 0.95rem;
}

.status:not(.listening) {
  background: #f1f5f9;
  color: #475569;
}

.status.listening {
  background: #dcfce7;
  color: #166534;
  border: 2px solid #22c55e;
}

.log-section h3 {
  margin: 0 0 0.5rem 0;
  font-size: 0.95rem;
  color: #475569;
}

.log {
  max-height: 280px;
  overflow-y: auto;
  border: 1px solid #e2e8f0;
  border-radius: 8px;
  padding: 0.75rem;
  background: #f8fafc;
}

.call-mode-section {
  margin-bottom: 1rem;
  padding: 0.75rem;
  background: #f8fafc;
  border-radius: 8px;
  border: 1px solid #e2e8f0;
}
.checkbox-label {
  display: flex;
  align-items: center;
  gap: 0.5rem;
  cursor: pointer;
  font-weight: 600;
  margin-bottom: 0.25rem;
}
.checkbox-label input { width: 1.1rem; height: 1.1rem; }
.call-hint {
  margin: 0.25rem 0 0.5rem 0;
  font-size: 0.85rem;
  color: #475569;
}
.device-row {
  margin-top: 0.5rem;
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.5rem;
}
.device-row label { font-size: 0.9rem; min-width: 180px; }
.device-select {
  flex: 1;
  min-width: 160px;
  padding: 0.4rem 0.6rem;
  border: 2px solid #e2e8f0;
  border-radius: 6px;
  font-size: 0.9rem;
  background: white;
}
.call-instructions {
  margin-top: 0.75rem;
  padding-top: 0.75rem;
  border-top: 1px solid #e2e8f0;
  font-size: 0.8rem;
  color: #475569;
}
.call-instructions ul { margin: 0.25rem 0 0 1rem; }
.call-instructions a { color: #2563eb; }

.log-item {
  padding: 0.4rem 0;
  border-bottom: 1px solid #e2e8f0;
  font-size: 0.85rem;
  display: grid;
  grid-template-columns: auto auto 1fr auto 1fr;
  gap: 0.5rem;
  align-items: start;
}
.log-item.inbound { background: #f0fdf4; }
.log-dir {
  font-weight: bold;
  color: #64748b;
}
.log-item.inbound .log-dir { color: #16a34a; }

.log-item:last-child {
  border-bottom: none;
}

.log-time {
  color: #64748b;
  font-family: monospace;
  white-space: nowrap;
}

.log-original {
  color: #1e293b;
}

.log-arrow {
  color: #94a3b8;
  font-weight: bold;
}

.log-translated {
  color: #0369a1;
}

.log-empty {
  color: #64748b;
  font-style: italic;
  padding: 0.5rem 0;
}
</style>
