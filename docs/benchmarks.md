# Benchmarks

<!-- markdownlint-disable MD013 -->

[English](benchmarks.md) | [한국어](benchmarks.ko.md)

These numbers answer one question: when the answer is in the store, how often does search return the record that contains it? No language model is involved, and nothing here says whether an agent then answers correctly.

## Results

### LongMemEval-S

About 50 conversations between a user and an assistant per question. All 470 questions that have an answer.

| The right conversation is | 0.5.1 | 0.6.0 |
| --- | --- | --- |
| ranked first | 83.2% | **92.3%** |
| in the first 5 | 94.9% | **98.3%** |

### LoCoMo

Ten long conversations between two people, 1,536 questions. Here the exact line has to be found, which is harder.

| The right line is | 0.7.0 | 0.8.0 |
| --- | --- | --- |
| ranked first | 44.0% | 43.9% |
| in the first 5 | 71.2% | 71.2% |
| in the first 10 | 79.9% | 79.5% |

0.8.0 changed the search for large stores with memories of different ages. LoCoMo has neither, so it shows that nothing got worse.

### A real store

42 questions about saved memories in a daily-used store with 82,000 records in Korean and English. The right memory was in the first three results 15 times with 0.7.0 and 29 times with 0.8.0. This is one person's store and a small sample.

## Speed

On a copy of the same store with 84,000 records and no SQLite statistics, which is what a new installation has. Median of 60 questions, each asked a second time:

| Search | 0.7.0 | 0.8.0 |
| --- | --- | --- |
| All projects | 2,273 ms | 34 ms |
| Current folder | 1,025 ms | 65 ms |

Ryzen 5 9600X, 10 threads in WSL 2, no GPU, with other programs running.

## How it was measured

Every conversation turn is stored as one memory. Each question is sent unchanged to `/search` with ten results. A question counts as found when a record marked by the authors of the dataset is among the results. Comparisons between versions use copies of the same stored data.

The harness starts its own server and does not touch `~/.memnest`:

```bash
python3 benchmarks/retrieval/run.py --binary ~/.local/bin/memnest --dataset locomo
```

LoCoMo takes about 25 minutes. LongMemEval-S in full takes many hours.

## Limits

- Both datasets are English small talk. They say little about code or other languages.
- LongMemEval-S has not been repeated since 0.6.0.
- Two runs of the same version differ by up to 0.3 points.

Results per question are in [`benchmarks/retrieval/results`](../benchmarks/retrieval/results/). Every experiment, including the ones that made things worse, is in the [benchmark log](notes/benchmarks-log.md).
