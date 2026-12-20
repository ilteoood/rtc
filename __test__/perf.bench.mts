import { getChunk as getChunkJs, split as splitJs } from "llm-splitter";
import { bench, describe } from "vitest";
import { ChunkStrategy, getChunk as getChunkRust, split as splitRust } from "..";

const line = "The quick brown fox jumps over the lazy dog while rust and javascript race through the document. ";
const document = Array.from({ length: 1000 }, (_, index) => `${index}: ${line.repeat(2)}`);
const singleString = [document.join("\n")];

const measureLength = (text: string) => (text.match(/[aeiou]/g) || []).length;

describe("split", () => {
  describe("simple string", () => {
    const input = singleString;
    bench("rust", () => {
      splitRust(input, { chunkSize: 512 });
    });

    bench("js", () => {
      splitJs(input, { chunkSize: 512 });
    });
  });

  describe("string array with correct size", () => {
    const input = document;
    bench("rust", () => {
      splitRust(input, { chunkSize: 512 });
    });

    bench("js", () => {
      splitJs(input, { chunkSize: 512 });
    });
  });

  describe("smaller than chunk size", () => {
    const input = [line.repeat(3)];
    bench("rust", () => {
      splitRust(input, { chunkSize: 512 });
    });

    bench("js", () => {
      splitJs(input, { chunkSize: 512 });
    });
  });

  describe("with overlap", () => {
    const input = document;
    bench("rust", () => {
      splitRust(input, { chunkSize: 512, chunkOverlap: 128 });
    });

    bench("js", () => {
      splitJs(input, { chunkSize: 512, chunkOverlap: 128 });
    });
  });

  describe("custom lengthFunction", () => {
    const input = document;
    const options = {
      chunkSize: 512,
      lengthFunction: measureLength,
    };

    bench("rust", () => {
      splitRust(input, options);
    });

    bench("js", () => {
      splitJs(input, options);
    });
  });

  describe("paragraph strategy", () => {
    const input = document;

    bench("rust", () => {
      splitRust(input, {
        chunkSize: 512,
        chunkStrategy: ChunkStrategy.Paragraph,
      });
    });

    bench("js", () => {
      splitJs(input, { chunkSize: 512, chunkStrategy: "paragraph" });
    });
  });
});

describe("getChunk", () => {
  describe("full string", () => {
    const input = document;

    bench("rust", () => {
      getChunkRust(input, 0, Number.MAX_SAFE_INTEGER);
    });

    bench("js", () => {
      getChunkJs(input, 0, Number.MAX_SAFE_INTEGER);
    });
  });

  describe("substring for start only", () => {
    const input = document;

    bench("rust", () => {
      getChunkRust(input, 20000);
    });

    bench("js", () => {
      getChunkJs(input, 20000, Number.MAX_SAFE_INTEGER);
    });
  });

  describe("substring for start and end", () => {
    const input = document;

    bench("rust", () => {
      getChunkRust(input, 20000, 40000);
    });

    bench("js", () => {
      getChunkJs(input, 20000, 40000);
    });
  });
});
