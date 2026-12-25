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

## Compared with other tools

Measured on 25 December 2026. Each cell shows how often the right conversation came first, and how often it was among the first five.

| | English question, English text | Korean question, Korean text | Korean question, English text |
| --- | :---: | :---: | :---: |
| **memnest** | 92%, 99% | 75%, 91% | 69%, 83% |
| MemPalace, multilingual model chosen at setup | 86%, 97% | 61%, 90% | 77%, 91% |
| MemPalace, default model | 90%, 98% | 3%, 4% | 9%, 11% |
| Atuin Threads | 70%, 86% | 36%, 56% | 7%, 8% |
| deja-vu | 79%, 82% | 50%, 61% | 5%, 5% |

- **Data:** 488 English passages from [Belebele](https://huggingface.co/datasets/facebook/belebele), asked in English and in Korean, and 2,000 Korean passages from [Ko-StrategyQA](https://huggingface.co/datasets/taeminlee/Ko-StrategyQA). Every passage became one Claude Code session file, and every tool imported the same files.
- **Questions:** 300 per column, sent as they are through each tool's MCP server, or `/search` for memnest. Agents often send a few keywords instead of a sentence, which helps the tools that match words.
- **Versions:** MemPalace 3.12.1, Atuin 18.29.0, deja-vu 0.26.3, and memnest after 0.8.0 with the fix for questions in another language. In an earlier run 0.8.0 itself put the right passage first for 28% of the Korean questions about English text, and 66% with the fix.
- **Not measured:** claude-mem, Mem0 and Hindsight. They send conversations to a model first, so the result depends on that model.

Memory was measured with the 488 English sessions stored and ten MCP sessions that had each searched once. It counts shared pages once. memnest peaked at 0.88 GB during ten searches at the same moment, held 0.64 GB afterwards, and 0.05 GB once it had released the model, which happens after 15 idle minutes. MemPalace can also run as one shared server, which was not measured. Tools that match words import much faster. The 2,000 Korean sessions took memnest 11 minutes, MemPalace 8 (15 with the multilingual model), Atuin 3 seconds and deja-vu 8.

```bash
python3 benchmarks/compare/run.py --help
```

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

- LongMemEval-S and LoCoMo are English small talk, and the passages in the comparison are encyclopedic. None of them says much about code.
- We wrote memnest and ran the comparison ourselves. The script and the result of each question are in [`benchmarks/compare`](../benchmarks/compare/).
- LongMemEval-S has not been repeated since 0.6.0.
- Two runs of the same version differ by up to 0.3 points.

Results per question are in [`benchmarks/retrieval/results`](../benchmarks/retrieval/results/). Every experiment, including the ones that made things worse, is in the [benchmark log](notes/benchmarks-log.md).
