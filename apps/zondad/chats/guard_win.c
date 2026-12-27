#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <stdint.h>

static INIT_ONCE g_job_once = INIT_ONCE_STATIC_INIT;
static HANDLE g_job_handle = NULL;

static BOOL CALLBACK zondad_init_job(PINIT_ONCE once, PVOID param, PVOID *ctx) {
    (void)once;
    (void)param;
    (void)ctx;
    HANDLE job = CreateJobObjectW(NULL, NULL);
    if (job == NULL) {
        return FALSE;
    }
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION info;
    ZeroMemory(&info, sizeof(info));
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if (!SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info, sizeof(info))) {
        CloseHandle(job);
        return FALSE;
    }
    g_job_handle = job;
    return TRUE;
}

int32_t zondad_guard_attach_pid(uint32_t pid) {
    if (pid == 0u) {
        return -1;
    }
    if (!InitOnceExecuteOnce(&g_job_once, zondad_init_job, NULL, NULL) || g_job_handle == NULL) {
        return -1;
    }
    HANDLE proc = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, FALSE, (DWORD)pid);
    if (proc == NULL) {
        return -1;
    }
    BOOL ok = AssignProcessToJobObject(g_job_handle, proc);
    CloseHandle(proc);
    return ok ? 0 : -1;
}
#endif
