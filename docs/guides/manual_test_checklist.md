# Manual test checklist

Checks the automated suites cannot make, because they depend on real models judging real pages.
Run them on a throwaway series, with your own test pages.

This repository is public: never paste a page's words, or a translation of them, into an issue, a
commit or this file. Note results as counts and region numbers.

Every query below runs against the live database:

```bash
docker compose exec -T db psql -U tladmin -d manga_library -c "<query>"
```

---

## 1. Refusal fields — do they change how often a model declines?

**Setting:** Settings → Translation → **Ask models to flag refusals** (global, off by default).

When it is on, every translated line also carries `refused` and `refusalReason`, and the model is
told to write `false` and `""` when it translated. Refusals written as text are still detected
when it is off. The risk being measured: offering the field may invite the model to use it.

**Set up**

- [ ] Pin one translation model in Settings: one of the models that declines often, such as a
      Gemini, Muse or Qwen model.
- [ ] Switch off **Use fallback models** (Settings → Model updates). Otherwise a declined region is handed to the next
      model, and the refusal is hidden behind its answer.
- [ ] Upload the test pages once, to a throwaway chapter, and let them finish.

**Run**

- [ ] With the setting off, press **Redo translation** on each test page. Repeat each page
      two or three times: refusals are random, and a handful of pages is a small sample.
- [ ] Switch the setting on and do the same on the same pages, the same number of times.
      It applies to jobs queued from then on; no restart is needed.

Use **Redo translation** for the whole page. A single-region redo goes through a plain-text path
that has no refusal fields.

**Read the result**

```sql
-- Per arm and model: how many regions ended translated, refused, unreadable or unanswered.
SELECT channel, tl_model, response_format, count(*) AS runs, sum(regions) AS regions,
       sum(translated) AS translated, sum(refused) AS refused, sum(unreadable) AS unreadable,
       sum(unavailable) AS no_answer,
       round(100.0 * sum(refused) / nullif(sum(regions), 0), 1) AS refused_pct
FROM translation_refusal_runs GROUP BY 1, 2, 3 ORDER BY 2, 1;

-- Did the model use the field, or still write its refusal as text?
SELECT r.channel, e->>'model' AS model,
       CASE WHEN e->>'reason' = 'declared_refusal' THEN 'used the field' ELSE 'as text' END AS how,
       sum((e->>'count')::int) AS n
FROM translation_refusal_runs r, jsonb_array_elements(r.refusals) e
GROUP BY 1, 2, 3 ORDER BY 2, 1, 3;
```

- [ ] **Pass:** `refused_pct` is about the same with the setting on (`channel = on`) as off. Refusals
      move from "as text" to "used the field", and the Reader shows the model's reason.
- [ ] **Fail:** noticeably more refusals with it on. Switch it off; refusals are still detected.
- [ ] Many `unreadable` or `no_answer` regions in one arm point to a format problem, not a refusal.
      Check that row's `response_format` (`loose`, `strict` or `json_object`).

**In the Reader**

- [ ] A declined region reads "The model declined this region", quotes the model's last stated
      reason, and its row says **Declined**.
- [ ] A refused **Redo TL** on a region shows a warning saying the model declined, not a silent
      stop.
- [ ] Reasons survive the switch: after a region was declined with a reason, turn the setting off
      and redo it. If it is declined again, the earlier reason is still shown. Once it translates,
      the reason is gone.

---

## 2. Vision QA crops — do they judge as well as the whole page?

**Settings:** Settings → Quality check → **Show regions instead of the whole page**, and, with it
on, **Skip regions that can't be cropped** (off sends the whole page; on flags them for review). Both are global and off by default.

Crops were added because the whole page is what a vision model is most likely to refuse. The
question here is whether QA still catches the same problems when it sees crops.

**A fair comparison needs both arms to judge identical text.** QA changes what it judges: a
correction rewrites a line, and a failed verdict re-translates it. So run QA once per arm, each on
its own copy of the same translated pages. Uploading the same image again copies its OCR and
translation instead of redoing them, as long as the models and cleanup settings match. Don't
change those between steps.

- [ ] **Source (no QA).** Set **Check translations with** to *Off*. In series **S1**, chapter **QA source**, upload
      the test pages and wait until they are translated and rendered.
- [ ] **Whole page.** Set it back to a vision mode (*Vision only*, or *Automatic* with a vision model),
      and switch **Show regions instead of the whole page** off. Create series **S2** with no overrides and,
      in it, chapter **QA page**. Upload the same files. They are copied from QA source, rendered,
      and judged on the whole page.
- [ ] **Crops.** Switch **Show regions instead of the whole page** on. Back in **S1**, create chapter
      **QA crops** and upload the same files. A copy prefers a source in the same series, so this
      one also comes from QA source, with the same starting text. It is judged on crops.

```sql
-- Verdicts side by side: the same image, the same region number, one row each.
SELECT pa.page_number AS page, a.bubble_reading_order AS region,
       a.qa_status AS whole_page, b.qa_status AS crops,
       left(a.qa_feedback, 70) AS whole_page_note, left(b.qa_feedback, 70) AS crops_note
FROM chapters ca
JOIN pages pa ON pa.chapter_id = ca.id
JOIN ocr_regions a ON a.page_id = pa.id
JOIN pages pb ON pb.image_id = pa.image_id
JOIN chapters cb ON cb.id = pb.chapter_id AND cb.title = 'QA crops'
JOIN ocr_regions b ON b.page_id = pb.id AND b.bubble_reading_order = a.bubble_reading_order
WHERE ca.title = 'QA page'
ORDER BY 1, 2;

-- Totals per arm.
SELECT c.title, r.qa_status, count(*) FROM ocr_regions r
JOIN pages p ON p.id = r.page_id JOIN chapters c ON c.id = p.chapter_id
WHERE c.title IN ('QA page', 'QA crops') GROUP BY 1, 2 ORDER BY 1, 2;
```

- [ ] **Pass:** crops catch about as many problems (`failed`, `direct_fix`, `reject_sfx`) as the
      whole page.
- [ ] For each disagreement, open that region in both chapters and decide which verdict was right.
      Note the page and region numbers, not the words.
- [ ] **Refusals:** count QA refusals in each arm. Crops should be refused less often, or no more:

      ```bash
      docker compose logs worker | grep -E "\[QA\] VLM model .* returned refused"
      ```

- [ ] Check what was actually sent:

      ```bash
      docker compose logs worker | grep -E "page_shown=|sending the page|out of vision QA"
      ```

      `page_shown` is the share of the page the crops covered. Near 100% means the crops were
      almost the whole page anyway. "sending the page" means a region could not be cropped and
      the whole page went instead.

**Because QA can re-translate a failed region and judge it again, these are final outcomes,
not first verdicts.** A region whose first verdict was `failed` may end as `passed` after a retry.

**Skipping a region that can't be cropped** (*Skip It, Flag for Review*) is rare: it needs a region
whose box is missing, has no area, or lies outside the page. With it on, such a region is left out
of vision QA and marked for review with a note starting "Not checked by vision QA:". The rest of
the page is still judged. Automated tests cover this; you will rarely see it on real pages.
