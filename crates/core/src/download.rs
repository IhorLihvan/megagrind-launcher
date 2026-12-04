use crate::ctx::{Cancelled, Ctx};
use crate::events::{Event, ProgressInfo};
use crate::hashing::{Algo, Hasher};
use anyhow::{anyhow, bail, Context, Result};
use futures::{stream, StreamExt, TryStreamExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;

#[derive(Debug, Clone)]
pub struct Job {
    /// Дзеркала; пробуються по черзі.
    pub urls: Vec<String>,
    pub dest: PathBuf,
    pub algo: Algo,
    pub hash: Option<String>,
    /// 0 — розмір невідомий.
    pub size: u64,
}

/// Перевіряє, які файли вже на місці, і повертає лише ті, що треба качати.
pub async fn filter_needed(ctx: &Ctx, jobs: Vec<Job>) -> Vec<Job> {
    stream::iter(jobs)
        .map(|j| async move {
            let ok = match &j.hash {
                Some(h) => ctx.cache.matches(&j.dest, j.algo, h, Some(j.size)).await,
                None => tokio::fs::metadata(&j.dest).await.is_ok(),
            };
            (j, ok)
        })
        .buffer_unordered(32)
        .filter_map(|(j, ok)| async move { if ok { None } else { Some(j) } })
        .collect()
        .await
}

/// Перевіряє наявні файли й докачує відсутні/биті.
pub async fn ensure_all(ctx: &Ctx, label: &str, jobs: Vec<Job>, concurrency: usize) -> Result<()> {
    let need = filter_needed(ctx, jobs).await;
    ctx.check_cancel()?;
    download_all(ctx, label, need, concurrency).await
}

/// Качає все без попередньої перевірки.
pub async fn download_all(ctx: &Ctx, label: &str, jobs: Vec<Job>, concurrency: usize) -> Result<()> {
    if jobs.is_empty() {
        return Ok(());
    }
    let total: u64 = jobs.iter().map(|j| j.size).sum();
    let done = Arc::new(AtomicU64::new(0));
    ctx.rep.stage(label);

    let ticker = {
        let done = done.clone();
        let rep = ctx.rep.clone();
        let label = label.to_string();
        tokio::spawn(async move {
            let mut last = (Instant::now(), 0u64);
            let mut speed = 0f64;
            loop {
                tokio::time::sleep(Duration::from_millis(300)).await;
                let d = done.load(Ordering::Relaxed);
                let dt = last.0.elapsed().as_secs_f64();
                if dt > 0.0 {
                    let inst = d.saturating_sub(last.1) as f64 / dt;
                    speed = if speed == 0.0 { inst } else { speed * 0.7 + inst * 0.3 };
                }
                last = (Instant::now(), d);
                let eta = (speed > 1.0 && total > d).then(|| ((total - d) as f64 / speed) as u64);
                rep.send(Event::Progress(ProgressInfo {
                    stage: label.clone(),
                    done: d,
                    total,
                    speed_bps: speed as u64,
                    eta_secs: eta,
                }));
            }
        })
    };

    let res: Result<()> = stream::iter(jobs)
        .map(|j| {
            let done = done.clone();
            async move { fetch_one(ctx, &j, &done).await }
        })
        .buffer_unordered(concurrency.max(1))
        .try_collect::<Vec<()>>()
        .await
        .map(|_| ());

    ticker.abort();
    ctx.rep.send(Event::Progress(ProgressInfo {
        stage: label.to_string(),
        done: done.load(Ordering::Relaxed),
        total,
        speed_bps: 0,
        eta_secs: None,
    }));
    let _ = ctx.cache.save();
    res
}

async fn fetch_one(ctx: &Ctx, job: &Job, done: &AtomicU64) -> Result<()> {
    if job.urls.is_empty() {
        bail!("немає URL для {}", job.dest.display());
    }
    let tries = job.urls.len().max(3);
    let mut last_err = anyhow!("невідома помилка");
    for attempt in 0..tries {
        ctx.check_cancel()?;
        let url = &job.urls[attempt % job.urls.len()];
        let mut counted = 0u64;
        match try_once(ctx, job, url, done, &mut counted).await {
            Ok(()) => return Ok(()),
            Err(e) => {
                if crate::ctx::is_cancelled(&e) {
                    return Err(e);
                }
                done.fetch_sub(counted, Ordering::Relaxed);
                tracing::warn!("{} (спроба {}): {e:#}", url, attempt + 1);
                last_err = e.context(format!("{url}"));
                if attempt + 1 < tries {
                    let wait = Duration::from_millis(500 * (1 << attempt.min(5)));
                    tokio::select! {
                        _ = tokio::time::sleep(wait) => {}
                        _ = ctx.cancel.cancelled() => return Err(Cancelled.into()),
                    }
                }
            }
        }
    }
    Err(last_err.context(format!("не вдалося завантажити {}", job.dest.display())))
}

async fn try_once(ctx: &Ctx, job: &Job, url: &str, done: &AtomicU64, counted: &mut u64) -> Result<()> {
    let resp = tokio::select! {
        r = ctx.http.get(url).send() => r?,
        _ = ctx.cancel.cancelled() => return Err(Cancelled.into()),
    };
    let status = resp.status();
    if status.as_u16() == 429 {
        let secs = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(5)
            .min(120);
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(secs)) => {}
            _ = ctx.cancel.cancelled() => return Err(Cancelled.into()),
        }
        bail!("HTTP 429, очікування {secs}с");
    }
    if !status.is_success() {
        bail!("HTTP {status}");
    }

    if let Some(p) = job.dest.parent() {
        tokio::fs::create_dir_all(p).await?;
    }
    let mut part = job.dest.clone().into_os_string();
    part.push(".part");
    let part = PathBuf::from(part);

    let mut file = tokio::fs::File::create(&part).await.with_context(|| format!("{}", part.display()))?;
    let mut hasher = Hasher::new(job.algo);
    let mut size = 0u64;
    let mut body = resp.bytes_stream();
    let result: Result<()> = async {
        loop {
            let chunk = tokio::select! {
                c = body.next() => c,
                _ = ctx.cancel.cancelled() => return Err(Cancelled.into()),
            };
            let Some(chunk) = chunk else { break };
            let chunk = chunk?;
            hasher.update(&chunk);
            file.write_all(&chunk).await?;
            size += chunk.len() as u64;
            *counted += chunk.len() as u64;
            done.fetch_add(chunk.len() as u64, Ordering::Relaxed);
        }
        file.flush().await?;
        Ok(())
    }
    .await;
    drop(file);
    if let Err(e) = result {
        let _ = tokio::fs::remove_file(&part).await;
        return Err(e);
    }

    let got = hasher.finish();
    let verify = || -> Result<()> {
        if job.size > 0 && size != job.size {
            bail!("розмір {size} замість {}", job.size);
        }
        if let Some(h) = &job.hash {
            if !got.eq_ignore_ascii_case(h) {
                bail!("хеш не збігся (отримано {got}, очікувалось {h})");
            }
        }
        Ok(())
    };
    if let Err(e) = verify() {
        let _ = tokio::fs::remove_file(&part).await;
        return Err(e);
    }
    tokio::fs::rename(&part, &job.dest).await.with_context(|| format!("{}", job.dest.display()))?;
    ctx.cache.record(&job.dest, job.algo, &got);
    Ok(())
}

/// Завантажити невеликий документ у пам'ять (JSON тощо).
pub async fn get_bytes(ctx: &Ctx, url: &str) -> Result<Vec<u8>> {
    let mut last = anyhow!("?");
    for attempt in 0..3u32 {
        ctx.check_cancel()?;
        let r = async {
            let resp = ctx.http.get(url).send().await?;
            if !resp.status().is_success() {
                bail!("HTTP {}", resp.status());
            }
            Ok(resp.bytes().await?.to_vec())
        }
        .await;
        match r {
            Ok(b) => return Ok(b),
            Err(e) => {
                last = e.context(url.to_string());
                tokio::time::sleep(Duration::from_millis(400 * (1 << attempt))).await;
            }
        }
    }
    Err(last)
}
