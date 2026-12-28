# 리뷰용 소스 묶음

외부 검토자에게 줄 소스는 `git archive`로 만듭니다. 커밋에 담긴 추적 파일만 들어가므로 작업 폴더의 비밀 파일, 로그, 빌드 산출물, 커밋하지 않은 변경은 섞이지 않습니다.

```bash
mkdir -p artifacts/review
git archive --format=tar.gz -o "artifacts/review/hololive-bot-$(git rev-parse --short HEAD).tar.gz" HEAD
```

일부만 전달할 때는 명령 끝에 경로를 붙입니다.

## 확인

- 묶음에는 커밋 ID가 기록됩니다. `gzip -dc <묶음> | git get-tar-commit-id`로 확인합니다.
- 내용은 같은 커밋으로 다시 만든 결과와 비교합니다. 압축 결과는 도구 버전에 따라 달라질 수 있으므로 압축을 푼 상태로 비교합니다.

```bash
cmp <(gzip -dc <묶음>) <(git archive --format=tar <커밋 ID>)
```

- 아직 커밋하지 않은 변경은 로컬 브랜치에 커밋한 뒤 묶습니다.
- `artifacts/`는 추적하지 않습니다.
