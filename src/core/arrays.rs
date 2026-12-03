//! 可增长的 Float64 缓冲区，避免为未知样本数反复扩容拷贝。

#[derive(Clone, Debug, Default)]
pub struct Float64Builder {
    data: Vec<f64>,
}

impl Float64Builder {
    pub fn new(capacity: usize) -> Self {
        Self {
            data: Vec::with_capacity(capacity.max(1)),
        }
    }

    pub fn push(&mut self, value: f64) {
        self.data.push(value);
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// 只读视图，长度等于已写入元素数。
    pub fn view(&self) -> &[f64] {
        &self.data
    }

    pub fn to_vec(self) -> Vec<f64> {
        self.data
    }
}

impl From<Vec<f64>> for Float64Builder {
    fn from(data: Vec<f64>) -> Self {
        Self { data }
    }
}
