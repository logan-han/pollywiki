# GitHub Actions self-hosted runner on CodeBuild Lambda compute, used for
# sources that refuse non-Australian traffic (They Vote For You). Lambda
# compute bills per second with no idle cost; the AU job runs a few minutes
# nightly, which rounds to roughly ten cents a month.

# The runner reaches GitHub through the account's GitHub source credential, a
# PAT with repo scope that is kept out of Terraform so it never lands in state.
# Set or rotate it with
#   aws codebuild import-source-credentials --region ap-southeast-2 \
#     --server-type GITHUB --auth-type PERSONAL_ACCESS_TOKEN --token "$PAT"
removed {
  from = aws_codebuild_source_credential.github

  # Forget the credential without deleting it.
  lifecycle {
    destroy = false
  }
}

resource "aws_iam_role" "codebuild_runner" {
  name = "${var.project}-codebuild-runner"
  assume_role_policy = jsonencode({
    Version = "2012-10-17"
    Statement = [{
      Effect    = "Allow"
      Principal = { Service = "codebuild.amazonaws.com" }
      Action    = "sts:AssumeRole"
    }]
  })
}

resource "aws_iam_role_policy" "codebuild_runner" {
  name = "logs"
  role = aws_iam_role.codebuild_runner.id
  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [{
      Effect = "Allow"
      Action = ["logs:CreateLogGroup", "logs:CreateLogStream", "logs:PutLogEvents"]
      Resource = ["arn:aws:logs:${var.region}:${local.account_id}:log-group:/aws/codebuild/${var.project}-gha-runner*"]
    }]
  })
}

resource "aws_codebuild_project" "gha_runner" {
  name          = "${var.project}-gha-runner"
  description   = "GitHub Actions runner with Australian egress for pollywiki ingest"
  service_role  = aws_iam_role.codebuild_runner.arn
  build_timeout = 15

  artifacts {
    type = "NO_ARTIFACTS"
  }

  environment {
    compute_type = "BUILD_LAMBDA_1GB"
    type         = "ARM_LAMBDA_CONTAINER"
    image        = "aws/codebuild/amazonlinux-aarch64-lambda-standard:nodejs24"
  }

  source {
    type     = "GITHUB"
    location = "https://github.com/${var.github_repository}.git"
  }
}

# Turns the project into an Actions runner: CodeBuild starts a build for each
# queued workflow job that targets runs-on: codebuild-<project>-...
resource "aws_codebuild_webhook" "gha_runner" {
  project_name = aws_codebuild_project.gha_runner.name
  build_type   = "BUILD"

  filter_group {
    filter {
      type    = "EVENT"
      pattern = "WORKFLOW_JOB_QUEUED"
    }
  }
}
