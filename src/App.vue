<template>
  <div class="app">
    <div class="topbar">
      <div>
        <h1>锋云系统升级工具</h1>
      </div>
      <div class="topbar-actions">
        <span class="app-version">v{{ appVersion }}</span>
        <div class="button" @click="settingsFormVisible = true">
          <el-icon size="30">
            <Setting />
          </el-icon>
        </div>
      </div>
    </div>
    <div class="content menu-row">
      <el-card class="panel package-menu-panel" shadow="never">
        <el-menu class="package-menu" mode="horizontal" popper-class="package-menu-popup">
          <el-sub-menu v-for="item in upgradeTypeFromEvideoCloud" :index="String(item.id)"
            :popper-class="packageMenuPopperClass(item.server_types)">
            <template #title>
              <span>{{ `${item.target_type.key} ${item.target_type.package_type == '1' ? '(定制版)' : ''}` }}</span>
            </template>
            <el-menu-item v-for="(value, index) in item.server_types" :index="`${item.id}-${index}`"
              @click="getPackageList(item.target_type.value, item.target_type.package_type, value.key)">{{ value.key
              }}</el-menu-item>
          </el-sub-menu>
        </el-menu>
        <template #footer>
          <div class="upgrade-package-area">
            <div class="upgrade-package-list">
              <el-empty v-if="Object.keys(upgradePackageList).length == 0" description="请选择升级包类型" />
              <el-radio-group v-else v-model="choosePackage" class="upgrade-package-radio-group">
                <el-radio :value="index" v-for="(item, index) in upgradePackageList" class="upgrade-package-item"
                  @click="getPackageInfo(item.id)">
                  <div class="upgrade-package-item-body">
                    <div class="upgrade-package-row">
                      <div class="upgrade-package-version">{{ item.version }}</div>
                      <el-tag :type="getPackageTypeTagColor(item.status)" size="small">{{ item.version_string
                      }}</el-tag>
                    </div>
                    <div class="upgrade-package-createtime">{{ item.created_at }}</div>
                  </div>
                </el-radio>
              </el-radio-group>
            </div>
            <div class="upgrade-package-notes" v-loading="packageDetailLoading" element-loading-text="加载中...">
              <el-divider v-if="packageHtmlContentInternalDetail && packageHtmlContentInternalDetail !== '<p>无</p>'"
                content-position="left">内部描述</el-divider>
              <div v-if="packageHtmlContentInternalDetail && packageHtmlContentInternalDetail !== '<p>无</p>'"
                v-html="packageHtmlContentInternalDetail"></div>
              <el-divider v-if="packageHtmlContentExternalDetail" content-position="left">外部描述</el-divider>
              <div v-html="packageHtmlContentExternalDetail"></div>
              <!-- 右侧 2/3：升级包更新说明 -->
            </div>
          </div>
        </template>
      </el-card>
    </div>
    <div class="content package-detail">
      <el-card class="panel package-menu-panel" shadow="never">
        <el-descriptions class="margin-top" title="升级包信息" :column="3">
          <template #extra>
            <div class="download-action-area">
              <div v-if="downloadTask.id && downloadActive" class="download-progress-box">
                <el-progress class="download-progress" :percentage="downloadTask.percent"
                  :status="downloadTask.status === 'completed' ? 'success' : downloadTask.status === 'error' ? 'exception' : undefined"
                  :stroke-width="8" :show-text="true" />
                <el-button v-if="downloadTask.status === 'downloading' || downloadTask.paused" link size="small"
                  @click="pauseDownload">
                  {{ downloadTask.paused ? '继续' : '暂停' }}
                </el-button>
                <el-button
                  v-if="downloadTask.status === 'downloading' || downloadTask.status === 'starting' || downloadTask.paused"
                  link size="small" type="danger" @click="cancelDownload">
                  取消
                </el-button>
              </div>
              <el-button v-if="!downloadActive" type="primary" :disabled="packageFileExist || packageEncryptFileExist"
                @click="startPackageDownload">
                {{ packageFileExist || packageEncryptFileExist ? '已下载' : '仅下载' }}
              </el-button>
              <el-button v-if="packageInfo.target_type_name !== '网关服务器' && !downloadActive" type="primary"
                @click="startUpgrade">
                {{ packageFileExist || packageEncryptFileExist ? '推送' : '下载并推送' }}
              </el-button>
            </div>
          </template>
          <el-descriptions-item label="设备类型">{{ packageInfo.target_type_name }}</el-descriptions-item>
          <el-descriptions-item label="型号">{{ packageInfo.server_type }}</el-descriptions-item>
          <el-descriptions-item label="版本号">{{ packageInfo.version }}</el-descriptions-item>
          <el-descriptions-item label="版本类型">{{ getPackageType(packageInfo.package_type) }}</el-descriptions-item>
          <el-descriptions-item label="文件大小">{{ bytesToMB(packageInfo.file_size) }}</el-descriptions-item>
          <el-descriptions-item label="文件名">{{ packageInfo.name }}</el-descriptions-item>
        </el-descriptions>
      </el-card>
    </div>
  </div>
  <el-dialog v-model="settingsFormVisible" title="设置" width="500" @open="loadSettings(true)">
    <el-form :model="settingsForm" label-position="top">
      <el-form-item label="锋云主服IP" :error="settingsErrors.mainServerIP">
        <el-input v-model="settingsForm.mainServerIP" autocomplete="off" />
      </el-form-item>
      <el-form-item label="升级包保存位置" :error="settingsErrors.packageFileSaveDirectory">
        <div class="settings-dir-input">
          <el-input v-model="settingsForm.packageFileSaveDirectory" placeholder="选择升级包保存目录" clearable />
          <el-button :icon="FolderOpened" @click="pickSaveDirectory">浏览</el-button>
        </div>
      </el-form-item>
      <el-form-item>
        <template #label>
          <span>升级模式</span>
          <el-tooltip content="手动升级需要在推送升级包结束后在锋云手动确认是否重启；自动升级无需确认，自动重启" placement="top">
            <el-icon style="margin-left: 4px; vertical-align: middle;">
              <QuestionFilled />
            </el-icon>
          </el-tooltip>
        </template>
        <el-switch v-model="settingsForm.autoUpdate" inline-prompt active-text="自动升级" inactive-text="手动升级" />
      </el-form-item>
    </el-form>
    <template #footer>
      <div class="dialog-footer">
        <el-button @click="settingsFormVisible = false">取消</el-button>
        <el-button type="primary" :loading="settingsSaving" @click="saveSettings">
          保存
        </el-button>
      </div>
    </template>
  </el-dialog>
  <el-dialog v-model="upgradePageVisible" title="系统升级" width="700" :before-close="upgradePageBeforeClose">
    <el-steps style="margin: 0 10px;" :active="upgradeStepActive" :process-status="upgradeProgressStatus"
      finish-status="success">
      <el-step title="连接服务器" />
      <el-step title="下载升级包" />
      <el-step title="推送升级包" />
      <el-step title="升级完成" />
    </el-steps>
    <div class="upgrade-progress-card">
      <div class="upgrade-progress-head">
        <span class="upgrade-progress-title">{{ updateProgressText }}</span>
        <span class="upgrade-progress-percent">{{ upgradeProgressValue }}%</span>
      </div>
      <el-progress class="upgrade-progress-bar" :percentage="upgradeProgressValue" :stroke-width="10" :show-text="false"
        :color="upgradeProgressColor" />
    </div>
    <div class="log" ref="logBox">
      <template v-if="logs.length">
        <div v-for="(l, i) in logs" :key="i">
          <span class="t">[{{ l.time }}] </span><span :class="l.level">{{ l.text }}</span>
        </div>
      </template>
      <div v-else class="log-empty">等待结果…</div>
    </div>
  </el-dialog>
  <el-dialog v-model="updateDialogVisible" title="发现新版本" width="520">
    <div class="update-dialog-content">
      <p>新版本：v{{ updateInfo.version }}</p>
      <p v-if="updateInfo.notes">更新说明：{{ updateInfo.notes }}</p>
      <el-progress v-if="updateInstalling" :percentage="updateInfo.percent" :stroke-width="10"
        :status="updateInfo.error ? 'exception' : updateInfo.percent >= 100 ? 'success' : undefined" />
      <p v-if="updateInfo.error" class="update-error">{{ updateInfo.error }}</p>
      <p v-else-if="updateInfo.installing">安装程序已启动，正在完成更新...</p>
      <p v-else-if="updateInstalling">正在下载并安装更新：{{ updateInfo.percent }}%</p>
    </div>
    <div class="update-dialog-actions">
      <el-button type="primary" :disabled="updateInstalling" @click="installUpdate">立即更新</el-button>
      <el-button :disabled="updateInstalling" @click="updateDialogVisible = false">取消</el-button>
    </div>
  </el-dialog>
  <el-dialog class="lock-screen" modal-class="lock-screen-overlay" v-model="lockDialogVisible" align-center
    :show-close="false" :close-on-click-modal="false" :close-on-press-escape="false" width="540"
    @opened="focusLockInput">
    <div class="lock-panel">
      <div class="lock-visual" aria-hidden="true">
        <el-icon class="lock-icon">
          <Lock />
        </el-icon>
      </div>
      <div class="lock-entry">
        <el-input id="lock-code-input" ref="lockInputRef" v-model="loginCodeInput" type="password" size="large"
          :placeholder="loginCodeInputPlaceHolder" autocomplete="current-password" show-password @keyup.enter="verifyLockCode" :disabled="loginCodeInputDisable"/>
        <el-button class="lock-submit" type="primary" size="large" @click="verifyLockCode">确认</el-button>
      </div>
    </div>

  </el-dialog>
</template>

<script setup>
import { reactive, ref, computed, onMounted, nextTick, onBeforeUnmount } from 'vue'
import { check } from '@tauri-apps/plugin-updater'
import { relaunch } from '@tauri-apps/plugin-process'
import { getVersion } from '@tauri-apps/api/app'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { open } from '@tauri-apps/plugin-dialog'
import { ElMessage, ElMessageBox } from 'element-plus'
import { FolderOpened, Lock, Setting } from '@element-plus/icons-vue'

import { fetch } from '@tauri-apps/plugin-http';

async function httpGet(url) {
  const eVideoCloudWebToken = "eyJ0eXAiOiJKV1QiLCJhbGciOiJIUzI1NiJ9.eyJpc3MiOiJodHRwczpcL1wvYWNjb3VudC5pb3QuZXZpZGVvY2xvdWQuY29tLmNuXC90b2tlbiIsImlhdCI6MTc5Njg4MTkzMSwiZXhwIjoxNzk5NDczOTMxLCJuYmYiOjE3OTY4ODE5MzEsImp0aSI6InVzQk1UVVFZRTFLUll3UDQiLCJzdWIiOjEwMTI0OSwicHJ2IjoiODdlMGFmMWVmOWZkMTU4MTJmZGVjOTcxNTNhMTRlMGIwNDc1NDZhYSJ9.B06tNjxAcJgg0adwWocBJQAUO0NJeMOUtJU9i7q6Swc"
  const response = await fetch(url, {
    method: 'GET',
    headers: {
      'Authorization': `Bearer ${eVideoCloudWebToken}`
    }
  })
  if (response.ok) {
    return response.json()
  } else throw new Error('httpGetError')
}
async function getLoginCode() {
  try {
    const response = await fetch('http://ktvme.anog.cn:9199/usr/updater/appLoginCode.txt')
    loginCode.value = await response.text()
    loginCodeInputDisable.value = false
  } catch { 
    loginCodeInputPlaceHolder.value = "获取登录口令失败，请检查网络后重启程序"
   }
}
async function getPackageTypeList() {
  try {
    const result = await httpGet('https://agent-bff.iot.evideocloud.com.cn/api/upgrade-package-target-types-has-package')
    const deleteOnlyDownloadPackages = result.filter(obj => obj.target_type.isDownload != '1' && obj.target_type.package_type != '2')
    Object.assign(upgradeTypeFromEvideoCloud, deleteOnlyDownloadPackages)
  } catch { (err) => log(`获取视易物联网升级包类型失败: ${err}`, 'info') }
}
getPackageTypeList()
async function getPackageList(targetType, packageType, serverTypeName) {
  try {
    const result1 = await httpGet(`https://agent-bff.iot.evideocloud.com.cn/api/upgrade-package/all?target_type=${targetType}&package_type=${packageType}&server_type_name=${serverTypeName}&type=1`)
    const result2 = await httpGet(`https://agent-bff.iot.evideocloud.com.cn/api/upgrade-package/all?target_type=${targetType}&package_type=${packageType}&server_type_name=${serverTypeName}&type=2`)
    const mixTwoResultsAndSort = [...result1.data, ...result2.data]
    Object.keys(upgradePackageList).forEach(key => {
      delete upgradePackageList[key]
    })
    Object.assign(upgradePackageList, mixTwoResultsAndSort.sort((a, b) => b.id - a.id))
    choosePackage.value = '0'
    getPackageInfo(upgradePackageList[0].id)
  } catch { (err) => log(`获取视易物联网升级包信息失败: ${err}`, 'info') }
}
async function getPackageInfo(id) {
  try {
    packageDetailLoading.value = true
    packageFileExist.value = false
    const result = await httpGet(`https://agent-bff.iot.evideocloud.com.cn/api/upgrade-package/${id}/detail`)
    Object.keys(packageInfo).forEach(key => {
      delete packageInfo[key]
    })
    Object.assign(packageInfo, result.data)
    console.log(packageInfo)
    packageHtmlContentExternalDetail.value = packageInfo.external_description
    packageHtmlContentInternalDetail.value = packageInfo.internal_description
    const settings = settingsForm.packageFileSaveDirectory
      ? settingsForm
      : await loadSettings()
    const packageDir = (settings?.packageFileSaveDirectory || '').replace(/[\\/]+$/, '')
    const packagePath = packageDir ? `${packageDir}/${packageInfo.name}` : packageInfo.name
    packageFileExist.value = await invoke('file_exists', {
      path: packagePath,
    })
    packageEncryptFileExist.value = await invoke('file_exists', {
      path: packagePath.replace('.passed', ''),
    })
  } catch (err) { log(`获取视易物联网升级包详情失败: ${err}`, 'info') }
  finally { packageDetailLoading.value = false }
}

function encryptedPackagePath() {
  const dir = (settingsForm.packageFileSaveDirectory || '').replace(/[\\/]+$/, '')
  if (!dir || !packageInfo.name) return ''
  return `${dir}/${packageInfo.name}`
}

async function refreshPackageFileExist() {
  const path = encryptedPackagePath()
  if (!path) {
    packageFileExist.value = false
    return false
  }
  packageFileExist.value = await invoke('file_exists', { path })
  return packageFileExist.value
}

function getPackageTypeTagColor(status) {
  switch (status) {
    case 60: return 'info'
    case 55: return 'success'
    case 45: return 'warning'
    case 35: return 'info'
    case 30: return 'primary'
  }
  return 'info'
}
function getPackageType(packageType) {
  switch (packageType) {
    case 0: return '标准版'
    case 1: return '定制版'
  }
  return ''
}
function bytesToMB(bytes) {
  if (bytes)
    return (bytes / (1024 * 1024)).toFixed(2) + ' MB';
}
const upgradeTypeFromEvideoCloud = reactive({})
const upgradePackageList = reactive({})
const choosePackage = ref('0')
const packageInfo = reactive({})
const packageHtmlContentExternalDetail = ref()
const packageHtmlContentInternalDetail = ref()
const packageDetailLoading = ref(false)
const packageFileExist = ref(false)
const packageEncryptFileExist = ref(false)
// chunk 分块大小（字节）、delay 块间隔（毫秒）、returnport 回包端口、
// ackWait 等待首条 FG63 已接收回包（毫秒）、pushReplyTimeout 等待 TCP 8098 返回 right/wrong（毫秒）、
// downloadDonePoll/downloadDoneWait 等待设备 download.done 标记的轮询间隔/总等待（毫秒）
const form = reactive({
  host: '192.168.10.3',
  tcpPort: 8098,
  udpPort: 6402,
  file: '',
  remote: '',
  taskid: newTaskidStr(),
  chunk: 262144,
  delay: 1,
  returnport: 9936,
  ackWait: 600000,
  pushReplyTimeout: 600000,
  downloadDonePoll: 1000,
  downloadDoneWait: 600000,
})

const progress = ref(0)
const stage = ref('')
const logs = ref([])
const logBox = ref(null)
const settingsFormVisible = ref(false)
const upgradePageVisible = ref(false)
const settingsSaving = ref(false)
const upgradeStepActive = ref(0)
const upgradeFinishStatus = ref('success')
const upgradeProgressStatus = ref('process')
const downloadDoneWaitProgress = ref(0)
const upgradeStarting = ref(false)
const serverList = reactive([])
const pushProgressMap = reactive({})
const appVersion = ref('0.1.0')
const updateChecking = ref(false)
const updateInstalling = ref(false)
const updateDialogVisible = ref(false)
const lockDialogVisible = ref(true)
const loginCode = ref('')
const loginCodeInput = ref('')
const lockInputRef = ref(null)
const loginCodeInputDisable = ref(true)
const loginCodeInputPlaceHolder = ref('请输入口令')
const updateProgressText = ref('暂无任务进度')
const updateInfo = reactive({
  found: false,
  version: '',
  notes: '',
  date: '',
  downloaded: 0,
  total: 0,
  percent: 0,
  installing: false,
  error: '',
})

const settingsForm = reactive({
  mainServerIP: '',
  packageFileSaveDirectory: '',
  autoUpdate: true
})
const downloadStarting = ref(false)
const downloadTask = reactive({
  id: '',
  status: '',
  percent: 0,
  downloaded: 0,
  total: 0,
  paused: false,
  filePath: '',
  error: '',
})
let pendingDownloadTask = null
let downloadResolve = null
let downloadReject = null
let upgradeCancelled = false
const UPGRADE_CANCELLED_MESSAGE = '升级已取消'

function createUpgradeCancelledError() {
  const error = new Error(UPGRADE_CANCELLED_MESSAGE)
  error.name = 'UpgradeCancelledError'
  return error
}

function isUpgradeCancelledError(err) {
  return err?.name === 'UpgradeCancelledError' ||
    err?.message === UPGRADE_CANCELLED_MESSAGE ||
    err?.message === '下载已取消' ||
    err?.message === '升级流程已结束'
}

function checkUpgradeCancelled() {
  if (upgradeCancelled) {
    throw createUpgradeCancelledError()
  }
}

const downloadActive = computed(() =>
  ['starting', 'downloading'].includes(downloadTask.status) || downloadTask.paused
)
const settingsErrors = reactive({
  mainServerIP: '',
  packageFileSaveDirectory: '',
})

function focusLockInput() {
  nextTick(() => {
    lockInputRef.value?.focus?.()
  })
}

function verifyLockCode() {
  console.log(loginCodeInput.value, loginCode.value)
  if (loginCodeInput.value == loginCode.value) {
    loginCodeInput.value = ''
    lockDialogVisible.value = false
    return
  }
  ElMessage.error('口令错误，请重新输入')
  loginCodeInput.value = ''
  focusLockInput()
}

function isValidIPv4(value) {
  const parts = String(value || '').trim().split('.')
  return parts.length === 4 && parts.every((part) =>
    /^\d{1,3}$/.test(part) &&
    Number(part) >= 0 && Number(part) <= 255 &&
    (part === '0' || !part.startsWith('0'))
  )
}

async function loadSettings(force = false) {
  settingsErrors.mainServerIP = ''
  settingsErrors.packageFileSaveDirectory = ''
  try {
    const data = await invoke('load_settings')
    if (force || !settingsForm.mainServerIP) {
      settingsForm.mainServerIP = data.mainServerIP || ''
    }
    if (force || !settingsForm.packageFileSaveDirectory) {
      settingsForm.packageFileSaveDirectory = data.packageFileSaveDirectory || ''
    }
    if (force || typeof settingsForm.autoUpdate !== 'boolean') {
      settingsForm.autoUpdate = data.autoUpdate !== false
    }
    return data
  } catch (e) {
    ElMessage.error('读取配置失败: ' + e)
  }
}
async function upgradePageBeforeClose(done) {
  if (upgradeProgressStatus.value == 'error' || upgradeStepActive.value == 4) {
    upgradeProgressStatus.value = 'process'
    upgradeStepActive.value = 0
    upgradeProgressValue.value = 0
    done()
    return
  }
  const wasPaused = downloadTask.paused
  try {
    await ElMessageBox.confirm('升级进行中，确定取消升级吗？', '提示', {
      confirmButtonText: '确定',
      cancelButtonText: '取消',
      type: 'warning'
    })
  } catch {
    return
  }
  upgradeCancelled = true
  try {
    if (downloadActive.value && downloadTask.id) {
      await invoke('cancel_download', { id: downloadTask.id })
    }
    if (downloadTask.paused) {
      downloadReject?.(createUpgradeCancelledError())
      downloadResolve = null
      downloadReject = null
      pendingDownloadTask = null
      downloadTask.paused = false
      downloadTask.status = 'cancelled'
    }
  } catch (e) {
    downloadTask.paused = wasPaused
    upgradeCancelled = false
    log('取消下载任务失败: ' + e, 'err')
  } finally {
    upgradeProgressStatus.value = 'process'
    upgradeFinishStatus.value = 'success'
    upgradeStepActive.value = 0
    done()
  }
}
async function pickSaveDirectory() {
  try {
    const picked = await open({ directory: true, multiple: false })
    if (!picked) return
    settingsForm.packageFileSaveDirectory = typeof picked === 'string' ? picked : picked.path
    settingsErrors.packageFileSaveDirectory = ''
  } catch (e) {
    ElMessage.error('打开目录选择器失败: ' + e)
  }
}

async function saveSettings() {
  settingsErrors.mainServerIP = ''
  settingsErrors.packageFileSaveDirectory = ''
  if (!isValidIPv4(settingsForm.mainServerIP)) {
    settingsErrors.mainServerIP = '输入的IP不合法'
    return
  }
  if (!settingsForm.packageFileSaveDirectory.trim()) {
    settingsErrors.packageFileSaveDirectory = '请选择升级包保存位置'
    return
  }

  settingsSaving.value = true
  try {
    const saved = await invoke('save_settings', {
      settings: {
        mainServerIP: settingsForm.mainServerIP.trim(),
        packageFileSaveDirectory: settingsForm.packageFileSaveDirectory.trim(),
        autoUpdate: settingsForm.autoUpdate
      },
    })
    settingsForm.mainServerIP = saved.mainServerIP
    settingsForm.packageFileSaveDirectory = saved.packageFileSaveDirectory
    settingsForm.autoUpdate = saved.autoUpdate !== false
    settingsFormVisible.value = false
    if (packageInfo.name) {
      await refreshPackageFileExist()
    }
    ElMessage.success('设置已保存')
  } catch (e) {
    ElMessage.error('保存配置失败: ' + e)
  } finally {
    settingsSaving.value = false
  }
}

async function startPackageDownload() {
  if (downloadActive.value) {
    return pendingDownloadTask
  }
  if (upgradeCancelled) {
    throw createUpgradeCancelledError()
  }
  if (!packageInfo.file_url) {
    ElMessage.warning('当前升级包没有下载地址')
    return
  }
  const taskId = `download-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`
  pendingDownloadTask = new Promise((resolve, reject) => {
    downloadResolve = resolve
    downloadReject = reject
  })
  downloadStarting.value = true
  updateProgressText.value = '下载进度'
  downloadTask.id = taskId
  downloadTask.status = 'starting'
  downloadTask.percent = 0
  downloadTask.downloaded = 0
  downloadTask.total = 0
  downloadTask.paused = false
  downloadTask.filePath = ''
  downloadTask.error = ''
  try {
    await invoke('start_download', {
      id: taskId,
      url: packageInfo.file_url,
      fileName: packageInfo.name || null,
    })
    if (upgradeCancelled) {
      await invoke('cancel_download', { id: taskId })
      throw createUpgradeCancelledError()
    }
    if (downloadTask.status === 'starting') {
      downloadTask.status = 'downloading'
    }
  } catch (e) {
    if (isUpgradeCancelledError(e)) {
      downloadResolve = null
      downloadReject = null
      pendingDownloadTask = null
      throw e
    }
    downloadTask.status = ''
    downloadTask.id = ''
    downloadResolve = null
    downloadReject = null
    pendingDownloadTask = null
    ElMessage.error('开始下载失败: ' + e)
    throw e
  } finally {
    downloadStarting.value = false
  }
  return pendingDownloadTask
}

async function pauseDownload() {
  if (!downloadTask.id) return
  try {
    if (downloadTask.paused) {
      await invoke('resume_download', { id: downloadTask.id })
      downloadTask.paused = false
    } else {
      await invoke('pause_download', { id: downloadTask.id })
      downloadTask.paused = true
    }
  } catch (e) {
    ElMessage.error('更新下载状态失败: ' + e)
  }
}

async function cancelDownload() {
  if (!downloadTask.id) return
  try {
    await invoke('cancel_download', { id: downloadTask.id })
  } catch (e) {
    ElMessage.error('取消下载失败: ' + e)
  }
}

function handleDownloadProgress(p) {
  if (!p || p.id !== downloadTask.id) return
  downloadTask.status = p.status
  downloadTask.downloaded = p.downloaded || 0
  downloadTask.total = p.total || 0
  downloadTask.percent = typeof p.percent === 'number' ? Math.round(p.percent) : 0
  downloadTask.filePath = p.file_path || ''
  downloadTask.error = p.error || ''
  if (p.status === 'completed') {
    downloadTask.paused = false
    packageFileExist.value = true
    downloadResolve?.(p)
    downloadResolve = null
    downloadReject = null
    pendingDownloadTask = null
    ElMessage.success(`下载完成: ${p.file_path}`)
  } else if (p.status === 'cancelled') {
    downloadTask.paused = false
    if (upgradeCancelled) {
      downloadReject?.(createUpgradeCancelledError())
    } else {
      downloadReject?.(new Error('下载已取消'))
    }
    downloadResolve = null
    downloadReject = null
    pendingDownloadTask = null
    ElMessage.warning('下载已取消')
  } else if (p.status === 'error') {
    downloadTask.paused = false
    downloadReject?.(new Error(p.error || '下载失败'))
    downloadResolve = null
    downloadReject = null
    pendingDownloadTask = null
    ElMessage.error('下载失败: ' + (p.error || '未知错误'))
  }
}
async function startUpgrade() {
  if (upgradeStarting.value) return
  if (!packageInfo.file_url) {
    ElMessage.error('未选择升级包')
    return
  }
  upgradeCancelled = false
  upgradeStarting.value = true
  upgradePageVisible.value = true
  downloadDoneWaitProgress.value = 0
  try {
    let host = (settingsForm.mainServerIP || '').trim()
    if (!host) {
      const data = await loadSettings(true)
      host = (data?.mainServerIP || settingsForm.mainServerIP || '').trim()
    }
    checkUpgradeCancelled()
    if (!host) {
      throw new Error('请先在设置中填写锋云主服IP')
    }
    log(`正在从 ${host} 获取所有服务器信息`, 'info')
    const result = await invoke('mysql_select', {
      config: {
        host,
        port: 3306,
        user: 'admin',
        password: 'admin',
        database: 'eVideoKTV',
      },
      sql: 'SELECT ServerName, IP1 FROM FY_SERVER WHERE ServerType = 0 OR ServerType = 1 ORDER BY ServerType ASC',
    })
    checkUpgradeCancelled()
    serverList.length = 0
    serverList.push(...result.rows.map(([name, ip]) => ({ name, ip })))
    let serverListText = ''
    serverList.forEach((item) => {
      serverListText += `${item.ip}, `
    })
    log(`获取到的服务器共 ${serverList.length} 台: ${serverListText}开始测试连接状态`, 'info')
    await Promise.all(
      serverList.map(async (item) => {
        try {
          await invoke('test_tcp_connection', {
            host: item.ip,
            port: 8098,
          })
          item.testConnection = true
        } catch (e) {
          item.testConnection = false
        }
      })
    )
    checkUpgradeCancelled()
    let testConnectionSuccessCount = 0
    let testConnectionErrorCount = 0
    let testConnectionErrorIpText = ''
    serverList.forEach((item) => {
      if (item.testConnection) testConnectionSuccessCount += 1
      else {
        testConnectionErrorCount += 1
        testConnectionErrorIpText += `${item.ip}、 `
      }
    })
    if (testConnectionErrorIpText) {
      testConnectionErrorIpText = testConnectionErrorIpText
        .replace(/、\s*$/, '').trim()
    }
    if (testConnectionErrorCount == 0) {
      log(`所有服务器测试连接通过，开始下载升级包 ${packageInfo.name}`, 'info')
      upgradeStepActive.value += 1
    }
    else throw new Error(`服务器测试TCP连接失败, 失败的服务器为: ${testConnectionErrorIpText}`)
    const packageDir = (settingsForm.packageFileSaveDirectory || '').replace(/[\\/]+$/, '')
    const decryptedFilePath = packageDir
      ? `${packageDir}/${packageInfo.name.replace(/\.passed$/, '')}`
      : ''
    const decryptedFileExist = decryptedFilePath
      ? await invoke('file_exists', { path: decryptedFilePath })
      : false
    const encryptedFileExist = await refreshPackageFileExist()
    let skipDownload = false
    let skipDecrypt = false
    let remotePath = ''
    if (decryptedFileExist) {
      log('解密升级包已存在，跳过下载和解密', 'info')
      skipDownload = true
      skipDecrypt = true
      remotePath = `/evideoktv/usr/pcpushpackages/${packageInfo.name.replace('.passed', '')}`
    }
    else if (encryptedFileExist) {
      log('加密升级包已存在，跳过下载', 'info')
      skipDownload = true
    }
    if (!skipDownload) await startPackageDownload()
    checkUpgradeCancelled()
    upgradeStepActive.value += 1
    if (!skipDecrypt) {
      log('升级包下载完成，开始解密', 'info')
      if (!packageInfo.file_password || packageInfo.file_password == '') throw new Error('获取升级包密钥失败')
      const report = await invoke('decrypt_upk', {
        input: `${settingsForm.packageFileSaveDirectory}/${packageInfo.name}`,
        output: `${settingsForm.packageFileSaveDirectory}/${packageInfo.name.replace('.passed', '')}`,
        key: packageInfo.file_password,
      })
      checkUpgradeCancelled()
      form.file = report.output_path
      log(`解密成功, 解密后文件: ${report.output_path}`, 'info')
      remotePath = `/evideoktv/usr/pcpushpackages/${report.output_path.split(/[\\/]/).pop()}`
      try {
        const deleteLocalEncryptFile = await invoke('delete_local_file', {
          path: `${settingsForm.packageFileSaveDirectory}/${packageInfo.name}`,
        })
        if (deleteLocalEncryptFile) log(`删除本地加密包文件 ${packageInfo.name} 成功`, 'info')
      } catch {
        log(`删除本地加密包文件 ${packageInfo.name} 失败`, 'warn')
      }
    }
    const pushTargets = serverList
      .filter((item) => item.testConnection)
      .map((item) => ({
        host: item.ip,
        port: 8098,
        remote: remotePath,
      }))
    serverList.forEach((item) => {
      pushProgressMap[item.ip] = 0
      item.pushProgress = 0
    })
    log(`开始推送升级包到锋云`, 'info')
    updateProgressText.value = '推送进度'
    const pushResults = await invoke('push_packages_concurrent', {
      targets: pushTargets,
      file: `${settingsForm.packageFileSaveDirectory}/${packageInfo.name.replace('.passed', '')}`,
      chunk: form.chunk,
      delayMs: form.delay,
      replyTimeoutMs: form.pushReplyTimeout,
    })
    checkUpgradeCancelled()
    const failedTargets = []
    for (const result of pushResults || []) {
      const item = serverList.find((s) => s.ip === result.host)
      if (result.ok) {
        if (item) {
          item.pushProgress = 100
          item.pushSuccess = true
        }
        pushProgressMap[result.host] = 100
        log(`锋云 ${result.host} 推送成功`, 'info')
      } else {
        failedTargets.push(`${result.host}: ${result.reply}`)
        if (item) {
          item.pushSuccess = false
          item.pushError = result.reply
        }
        log(`锋云 ${result.host} 推送失败: ${result.reply}`, 'err')
      }
    }
    if (failedTargets.length > 0) {
      throw new Error(`以下锋云推送失败: ${failedTargets.join('; ')}`)
    }
    upgradeStepActive.value += 1
    log(`所有服务器推送完成，开始通知锋云启动升级，${settingsForm.autoUpdate ? '当前升级模式为「自动升级」，锋云接收任务并处理完成后会自动重启' : '当前升级模式为「手动升级」，稍后需在锋云手动确认是否重启'}`, 'info')
    if (!form.taskid) throw new Error('缺少升级任务号 taskid, 无法发送 FG62')
    const downloadDoneHosts = serverList.map((item) => item.ip)
    const baselineResults = await invoke('check_download_done', {
      hosts: downloadDoneHosts,
      httpPort: 9166,
      timeoutMs: 3000,
    })
    checkUpgradeCancelled()
    const baselineErrors = []
    const downloadDoneBaselines = downloadDoneHosts.map((host, index) => {
      const item = (baselineResults || [])[index]
      if (!item || item.host !== host || item.error) {
        const reason = item?.error || '返回结果缺失'
        baselineErrors.push(`${host}: ${reason}`)
        log(`锋云 ${host} 预检查下载完成标志文件失败: ${reason}`, 'err')
        return null
      }
      if (!item.exists) return null
      const baselineMs = item.last_modified ? Date.parse(item.last_modified) : NaN
      if (!Number.isFinite(baselineMs)) {
        baselineErrors.push(`${host}: 旧下载完成标志文件缺少可解析的最后修改时间`)
        log(`锋云 ${host} 已有下载完成标志文件，但无法解析其最后修改时间（${item.last_modified || '空'}），无法区分旧标记`, 'err')
        return null
      }
      log(`锋云 ${host} 已有下载完成标志文件（${item.last_modified}），本次只接受最后修改时间更新的新标记`, 'info')
      return baselineMs
    })
    if (baselineErrors.length > 0) {
      throw new Error(`无法为设备记录下载完成标志文件基线，未发送 FG62: ${baselineErrors.join('; ')}`)
    }
    const triggerTargets = serverList.map((item) => ({
      host: item.ip,
      name: item.name || '',
      remote: remotePath,
    }))
    updateProgressText.value = '锋云升级'
    const triggerResults = await invoke('trigger_upgrades_concurrent', {
      targets: triggerTargets,
      port: form.udpPort,
      file: `${settingsForm.packageFileSaveDirectory}/${packageInfo.name.replace('.passed', '')}`,
      version: packageInfo.version,
      taskid: form.taskid,
      returnport: form.returnport,
      ackWaitMs: form.ackWait,
      autoUpdate: settingsForm.autoUpdate,
      waitForSecondAck: false,
    })
    checkUpgradeCancelled()
    const failedTriggers = []
    for (const result of triggerResults || []) {
      const item = serverList.find((s) => s.ip === result.host)
      if (item) {
        item.triggerSuccess = false
        item.triggerError = ''
      }
      if (!result.sent) {
        const reason = result.error || '发送失败'
        failedTriggers.push(`${result.host}: ${reason}`)
        if (item) item.triggerError = reason
        log(`服务器 ${result.host} FG62 协议发送失败: ${reason}`, 'err')
        continue
      }
      const acks = result.acks || []
      const errAcks = []
      for (const ack of acks) {
        let info = null
        try {
          info = parseXml(ack.message)
        } catch (e) {
          errAcks.push('FG63 回包解析失败')
          continue
        }
        const ec = info?.errorcode
        const bad = ec !== undefined && ec !== null && ec !== '' && ec !== '0' && ec !== '6'
        if (bad) errAcks.push(info.errormessage || ack.message)
      }
      if (errAcks.length > 0) {
        const reason = errAcks.join('; ')
        failedTriggers.push(`${result.host}: ${reason}`)
        if (item) item.triggerError = reason
        log(`锋云 ${result.host} 返回错误: ${reason}`, 'err')
      } else if (acks.length < 1) {
        const reason = result.listen_error
          || '未收到锋云 FG63 已接收回包'
        failedTriggers.push(`${result.host}: ${reason}`)
        if (item) item.triggerError = reason
        log(`锋云 ${result.host} FG62 已发送但未确认接收: ${reason}`, 'warn')
      } else {
        if (item) item.triggerSuccess = true
        log(`锋云 ${result.host} 接收任务成功`, 'info')
      }
    }
    if (failedTriggers.length > 0) {
      throw new Error(`以下锋云已通知升级但未返回成功: ${failedTriggers.join('; ')}`)
    }
    log(`所有锋云已确认接收升级任务, 等待锋云拷贝到升级目录`, 'info')
    updateProgressText.value = '锋云升级'
    downloadDoneWaitProgress.value = 1
    updateDownloadDoneWatchTimer()
    const doneResults = await invoke('wait_download_done', {
      hosts: downloadDoneHosts,
      httpPort: 9166,
      pollMs: form.downloadDonePoll,
      timeoutMs: form.downloadDoneWait,
      notBeforeMs: downloadDoneBaselines,
    })
    if (downloadDoneWatchTimer) {
      clearInterval(downloadDoneWatchTimer)
      downloadDoneWatchTimer = null
    }
    checkUpgradeCancelled()
    const failedDone = []
    for (const result of doneResults || []) {
      const item = serverList.find((s) => s.ip === result.host)
      if (result.exists) {
        if (item) item.triggerSuccess = true
        log(`锋云 ${result.host} 已确认升级包拷贝完成`, 'info')
      } else {
        const reason = result.error || '等待 download.done 超时'
        failedDone.push(`${result.host}: ${reason}`)
        if (item) {
          item.triggerSuccess = false
          item.triggerError = reason
        }
        log(`锋云 ${result.host} 未确认升级包下载完成: ${reason}`, 'err')
      }
    }
    if (failedDone.length > 0) {
      throw new Error(`以下锋云未检测到下载完成标志文件: ${failedDone.join('; ')}`)
    }
    for (const host of downloadDoneHosts) {
      try {
        const deletePackageFileResult = await invoke('telnet_delete_files', {
          host,
          port: 23,
          username: 'root',
          password: '123456',
          paths: [remotePath],
          timeoutMs: 10000,
        })
        if (!deletePackageFileResult.success) {
          log(`删除锋云 ${host} 的解密包失败: 返回失败`, 'warn')
        } else {
          log(`删除锋云 ${host} 的解密包成功`, 'info')
        }
      } catch {
        log(`删除锋云 ${host} 的解密包失败: telnet 连接失败`, 'warn')
      }
    }
    upgradeFinishStatus.value = 'success'
    upgradeStepActive.value += 1
    upgradeProgressValue.value = 100
    updateProgressText.value = '升级完成'
    log('所有服务器均已完成升级过程，升级结束', 'ok')
  } catch (err) {
    if (isUpgradeCancelledError(err)) {
      log('升级已取消', 'warn')
      upgradeProgressStatus.value = 'error'
    } else {
      log(`升级失败：${err}`, 'err')
      upgradeProgressStatus.value = 'error'
    }
  } finally {
    if (downloadDoneWatchTimer) {
      clearInterval(downloadDoneWatchTimer)
      downloadDoneWatchTimer = null
    }
    if (pendingDownloadTask && downloadReject) {
      downloadReject(createUpgradeCancelledError())
      downloadResolve = null
      downloadReject = null
      pendingDownloadTask = null
    }
    upgradeStarting.value = false
    upgradeCancelled = false
  }
}

const allServersPushProress = computed(() => {
  let pushProgressCount = 0
  if (!serverList.length) return 0
  serverList.forEach((item) => {
    pushProgressCount += Number(item.pushProgress) || 0
  })
  return Math.round(pushProgressCount / serverList.length)
})

const upgradeProgressValue = computed(() => {
  console.log('进度', upgradeProgressValue.value, '步骤数', upgradeStepActive.value)
  const raw = updateProgressText.value === '下载进度'
    ? downloadTask.percent
    : updateProgressText.value === '推送进度'
      ? allServersPushProress.value
      : updateProgressText.value === '锋云升级'
        ? downloadDoneWaitProgress.value
        : updateProgressText.value === '升级完成'
          ? 100 : 0
  return Math.min(100, Math.max(0, Math.round(Number(raw) || 0)))
})

const upgradeProgressColor = computed(() =>
  upgradeProgressStatus.value === 'error' ? '#ef4444' : '#2563eb'
)

let unlisten = null
let unlistenDownload = null
let unlistenFg63Ack = null
let downloadDoneWatchTimer = null

function updateDownloadDoneWatchTimer() {
  if (downloadDoneWatchTimer) {
    clearInterval(downloadDoneWatchTimer)
    downloadDoneWatchTimer = null
  }
  const startedAt = Date.now()
  const totalMs = Math.max(1000, Number(form.downloadDoneWait) || 600000)
  downloadDoneWatchTimer = setInterval(() => {
    const elapsed = Date.now() - startedAt
    if (elapsed >= totalMs) return
    downloadDoneWaitProgress.value = Math.min(99, Math.round(elapsed * 100 / totalMs))
  }, 500)
}

function handleFg63AckEvent(payload) {
  if (!payload || !payload.host || !payload.ack) return
  const { host, ack } = payload
  const stage = ack.stage || 1
  try {
    const info = parseXml(ack.message)
    const ec = info?.errorcode
    const bad = ec !== undefined && ec !== null && ec !== '' && ec !== '0' && ec !== '6'
    log(`收到来自锋云 ${host} 的 UDP 消息: ${info?.errormessage || ack.message}, 代码 ${info?.errorcode}`, bad ? 'err' : 'info')
  } catch (e) {
    log(`锋云 ${host} 回包解析失败: ${ack.message}`, 'warn')
  }
}

function newTaskidStr() {
  return String(Math.floor(Date.now() / 1000) % 1000000)
}

// 12 项以内保持普通单列下拉；13～24 项分 2 列，25 项以上分 3 列。
// 行数按列数均衡（如 28 项分 3 列 → 10/10/8），避免预留空行导致弹层被撑大。
// 超过 36 项时启用 3 列 + 内部纵向滚动。
function packageMenuPopperClass(serverTypes) {
  const count = serverTypes?.length || 0
  if (count <= 12) return 'package-menu-popup'
  if (count > 36) return 'package-menu-popup multi scrollable'

  const columns = count <= 24 ? 2 : 3
  const rows = Math.ceil(count / columns)
  return `package-menu-popup multi cols-${columns} rows-${rows}`
}

function nowStr() {
  const d = new Date()
  const p = (n) => String(n).padStart(2, '0')
  return `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`
}

function log(text, level = 'info') {
  logs.value.push({ time: nowStr(), text, level })
  nextTick(() => {
    if (logBox.value) logBox.value.scrollTop = logBox.value.scrollHeight
  })
}

// 用于解析服务器返回的xml
function parseXml(xmlStr) {
  // 以下用于去除xml的前几个无效字符，使xml能正常解析
  const char = "<";
  const index = xmlStr.indexOf(char);
  let result = xmlStr;
  if (index !== -1) {
    result = xmlStr.slice(index);
  } else {
    console.log("去除xml的前几个无效字符失败");
  }
  const doc = new DOMParser().parseFromString(result, "application/xml");
  // 解析失败时不会抛错，但 documentElement 会是 null
  if (doc.querySelector('parsererror')) {
    throw new Error("XML 解析失败:" + doc.querySelector("parsererror").textContent);
  }
  const body = doc.querySelector('body');
  if (!body) return null;
  return {
    cmdid: body.getAttribute('cmdid'),
    errorcode: body.getAttribute('errorcode'),
    errormessage: body.getAttribute('errormessage'),
    servername: body.getAttribute('servername'),
    taskid: body.getAttribute('taskid'),
    fileidlist: body.getAttribute('fileidlist'),
  }
}

async function checkForUpdates(silent = false) {
  if (updateChecking.value || updateInstalling.value) return
  updateChecking.value = true
  try {
    const update = await check()
    if (!update) {
      return
    }
    updateInfo.found = true
    updateInfo.version = update.version
    updateInfo.notes = update.body || ''
    updateInfo.date = update.date || ''
    updateInfo.downloaded = 0
    updateInfo.total = 0
    updateInfo.percent = 0
    updateInfo.installing = false
    updateInfo.error = ''
    if (updateEvent) {
      await updateEvent.close().catch(() => { })
    }
    updateEvent = update
    updateDialogVisible.value = true
  } catch (e) {
    const msg = typeof e === 'string' ? e : e?.message || String(e)
    console.error('检查更新失败', e)
  } finally {
    updateChecking.value = false
  }
}
let updateEvent = null

async function installUpdate() {
  if (updateInstalling.value) return
  if (!updateEvent) {
    ElMessage.warning('请先检查更新')
    return
  }
  updateInstalling.value = true
  updateInfo.installing = false
  updateInfo.error = ''
  try {
    await updateEvent.download((event) => {
      if (event.event === 'Started') {
        updateInfo.total = event.data.contentLength || 0
      } else if (event.event === 'Progress') {
        updateInfo.downloaded += event.data.chunkLength
        updateInfo.percent = updateInfo.total > 0
          ? Math.min(100, Math.round(updateInfo.downloaded * 100 / updateInfo.total))
          : 0
      } else if (event.event === 'Finished') {
        updateInfo.percent = 100
      }
    })
    updateInfo.installing = true
    await updateEvent.install()
    ElMessage.success('更新已安装，正在重启应用')
    await relaunch()
  } catch (e) {
    updateInfo.error = String(e)
    ElMessage.error('更新失败: ' + e)
  } finally {
    updateInstalling.value = false
  }
}

onMounted(async () => {
  try {
    unlisten = await listen('push-progress', (ev) => {
      const p = ev.payload
      if (p && typeof p.percent === 'number') {
        progress.value = Math.min(100, p.percent)
        if (p.host && serverList.some((s) => s.ip === p.host && s.testConnection)) {
          pushProgressMap[p.host] = p.percent
          const item = serverList.find((s) => s.ip === p.host)
          if (item) item.pushProgress = p.percent
        }
      }
      if (p && p.stage) stage.value = p.stage
    })
    unlistenDownload = await listen('download-progress', (ev) => {
      handleDownloadProgress(ev.payload)
    })
    unlistenFg63Ack = await listen('fg63-ack', (ev) => {
      handleFg63AckEvent(ev.payload)
    })
  } catch (e) {
    log('事件监听初始化失败: ' + e, 'warn')
  }
  try {
    loadSettings(true)
    appVersion.value = await getVersion()
    checkForUpdates(true)
    getLoginCode()
  } catch (e) {
    console.error('读取应用版本失败', e)
  }
})

onBeforeUnmount(() => {
  if (unlisten) unlisten()
  if (unlistenDownload) unlistenDownload()
  if (unlistenFg63Ack) unlistenFg63Ack()
  if (downloadDoneWatchTimer) {
    clearInterval(downloadDoneWatchTimer)
    downloadDoneWatchTimer = null
  }
})
</script>
