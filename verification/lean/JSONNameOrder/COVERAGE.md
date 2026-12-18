# 관측 JSON 객체 키의 정규 순서

임의 길이의 유효한 두 키를 UTF-16 코드 단위로 인코딩한 뒤 사전식으로 비교하는 순서는 엄격한 전순서다. 따라서 같은 키·값 쌍들의 순열 중 키가 엄격히 증가하는 멤버열은 하나뿐이다. 순서가 인코더마다 달라지면 같은 관측의 정규 바이트와 SHA-256이 달라져 검증이나 중복 판정이 어긋날 수 있다.

## 대상과 대응

대상: `hololive/hololive-model/src/contracts/sourceobservation/canonical.rs`의 `write_object`. 객체 멤버를 `left.0.encode_utf16().cmp(right.0.encode_utf16())`로 정렬한다. 이 비교는 명세(UTF-16 코드 단위의 사전식 비교)를 그대로 계산한다.

| Rust 연산 | `JSONNameOrder.lean`의 대응 |
| --- | --- |
| 디코딩된 멤버 이름(`&str`) | `Name`은 유효한 유니코드 스칼라의 목록이다. 입력 표현의 escape 차이와 UTF-8 바이트 길이는 이름의 의미에 포함하지 않는다. |
| `str::encode_utf16` | `prependUnits`와 `utf16`이 만드는 단일 단위 또는 상·하위 서로게이트 쌍이다. |
| `Iterator::cmp`로 두 코드 단위 열 비교 | 사전식 비교다. 짧은 쪽이 접두사이면 그쪽이 작다. |
| 정렬 결과의 유일성 | `compareJSONNamesUTF16`은 같은 순서를 스칼라 단위로 계산하는 비교기다. `agreesWithUTF16`이 두 비교의 일치를, `equalExactly`가 동등이 같은 이름일 때뿐임을 보인다. `irreflexive`, `transitive`, `trichotomy`로 전순서를 얻고, `canonicalMembersUnique`는 두 정렬 결과가 같은 멤버의 순열이면 값까지 포함해 동일함을 보인다. |
| 정렬 결과의 존재 | `canonicalMembersExist`는 이름이 중복되지 않은 모든 입력에 대해 엄격히 정렬된 순열을 구성한다. `keyLE_iff`와 Lean `List.mergeSort`의 순열·정렬 성질을 사용한다. 이로써 두 정렬 결과가 이미 존재한다는 전제 없이 유일성 정리를 적용할 수 있다. |

## 가정과 제외 범위

- 길이, 키 개수, 공통 접두사 길이에 탐색 상한이 없다. 실제 디코더가 유효 UTF-8과 스칼라 범위를 보장하고 중복 이름을 거부한다고 가정한다. 중복 이름이 없으므로 `sort_by`의 안정성과 관계없이 정렬 결과가 하나로 정해진다.
- `sort_by` 구현, 멤버 복사, 숫자·문자열의 정규 출력 전체, 중첩과 크기 제한, SHA 계산, JSON 디코더 자체는 증명하지 않는다.
- `canonical/tests.rs`의 `object_keys_sort_by_utf16_code_units_in_any_input_order`는 U+E000, U+FFFF, U+10000, ASCII 키를 여러 입력 순서와 escape 표기로 넣어 같은 정규 바이트가 나오는지 확인한다. U+10000의 첫 코드 단위 D800이 E000보다 작으므로 코드 포인트 순서와 결과가 다르다. 정렬을 `chars().cmp`로 바꾼 음성 대조에서 이 시험이 실패했다.

## 반증 실험

저장소 밖 복사본에서 U+E000..U+FFFF의 순위 `c.val + 0x110000`을 상수 `0xE000`으로 바꾸었다. 같은 `lake build`가 `rankInjective`와 `rankLtUnitsLt` 모두에서 종료 코드 **1**로 실패했다. 변형에서는 U+E000과 U+E001이 동률이며 U+E000을 U+10000보다 앞에 놓는다. 실제 UTF-16에서는 U+10000의 첫 단위 D800이 E000보다 작다. 원본 빌드는 종료 코드 **0**이었다.

`keyLE` 인자의 순서를 뒤집으면 `keyLE_iff`가 종료 1로 실패했다. 원본은 공리 감사 71개 선언(Lean 4.37.1)과 실제 정규화 시험 3건을 통과했다.

## 실행

`hololive-bot` 저장소 루트에서 실행한다.

```sh
bash scripts/ci/verify-tools.sh formal
cargo test --locked -p hololive-model --lib -- contracts::sourceobservation::canonical
```

동기화 커밋: 419d09b1e (직전 동기화 bf90a00a3)

`seal.sha256`이 모델·설정과 `canonical.rs`을 봉인한다. 봉인한 파일이 바뀌면 `verify-tools.sh formal`이 실패하므로, 대응을 다시 확인한 뒤 `formal --update-seal`로 갱신한다.
