/** 下拉筛选选项（FilterSelect 等通用控件使用） */
export interface SelectOption {
  value: string
  label: string
}

export function toOptions(values: ReadonlyArray<string>, emptyLabel?: string): SelectOption[] {
  const options = values.map(value => ({ value, label: value }))
  return emptyLabel ? [{ value: '', label: emptyLabel }, ...options] : options
}
